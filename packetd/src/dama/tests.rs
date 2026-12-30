// SPDX-License-Identifier: ISC

use std::collections::HashSet;

use bytes::Bytes;

use super::*;

fn leaving(frame: &'static [u8]) -> Leaving {
    Leaving::for_tests(frame)
}

fn turn(answer: &[&'static [u8]], data: &[&'static [u8]]) -> Report {
    let leave = |frames: &[&'static [u8]]| frames.iter().copied().map(leaving).collect();
    Report::Turn(Turn { answer: leave(answer), data: leave(data) })
}

fn said(departures: Vec<Departure>) -> Vec<(Bytes, bool)> {
    departures.into_iter().map(|going| (going.leaving.frame, going.skip_persistence)).collect()
}

fn marked(frame: &'static [u8]) -> (Bytes, bool) {
    (Bytes::from_static(frame), true)
}

fn unmarked(frame: &'static [u8]) -> (Bytes, bool) {
    (Bytes::from_static(frame), false)
}

fn under_a_master() -> Sending {
    let mut sending = Sending::default();
    assert_eq!(said(sending.hear(Report::MasterSpeaks)), []);
    sending
}

#[test]
fn a_port_with_no_link_under_a_master_sends_each_frame_at_once_by_carrier_sense() {
    let mut sending = Sending::default();
    let going = sending.hand_over(leaving(b"beacon")).into_iter().collect();
    assert_eq!(said(going), [unmarked(b"beacon")]);
}

#[test]
fn a_beacon_and_a_frame_for_a_third_station_wait_while_a_link_is_under_a_master() {
    let mut sending = under_a_master();
    assert!(sending.hand_over(leaving(b"beacon")).is_none());
    assert!(sending.hand_over(leaving(b"to a third station")).is_none());
    assert!(sending.is_holding());
}

#[test]
fn a_turn_is_the_answer_then_what_the_port_held_then_data_and_all_of_it_skips_persistence() {
    let mut sending = under_a_master();
    assert!(sending.hand_over(leaving(b"beacon")).is_none());
    assert!(sending.hand_over(leaving(b"to a third station")).is_none());
    assert_eq!(
        said(sending.hear(turn(&[b"rr"], &[b"i0", b"i1"]))),
        [
            marked(b"rr"),
            marked(b"beacon"),
            marked(b"to a third station"),
            marked(b"i0"),
            marked(b"i1"),
        ]
    );
    assert!(!sending.is_holding());

    assert!(sending.hand_over(leaving(b"the next beacon")).is_none());
}

#[test]
fn what_a_port_holds_goes_by_carrier_sense_once_its_last_link_under_a_master_is_gone() {
    let mut sending = under_a_master();
    assert_eq!(said(sending.hear(Report::MasterSpeaks)), []);
    assert!(sending.hand_over(leaving(b"beacon")).is_none());

    assert_eq!(said(sending.hear(Report::MasterGone)), []);
    assert!(sending.hand_over(leaving(b"to a third station")).is_none());

    let going = said(sending.hear(Report::MasterGone));
    assert_eq!(going, [unmarked(b"beacon"), unmarked(b"to a third station")]);
    assert!(!sending.goes_in_turns());
}

#[test]
fn a_master_says_when_it_speaks_and_when_it_is_gone() {
    let (port, reports) = crossbeam_channel::unbounded();
    let master = Master::speaks(port);
    let mut sending = Sending::default();
    assert_eq!(said(sending.hear(reports.try_recv().unwrap())), []);
    assert!(sending.goes_in_turns());

    drop(master);
    assert_eq!(said(sending.hear(reports.try_recv().unwrap())), []);
    assert!(!sending.goes_in_turns());
    assert!(reports.is_empty());
}

#[test]
fn the_dm_for_a_link_that_is_gone_goes_at_once_while_another_link_is_under_a_master() {
    let mut sending = under_a_master();
    assert!(sending.hand_over(leaving(b"beacon")).is_none());
    assert_eq!(said(sending.hear(turn(&[b"dm"], &[]))), [marked(b"dm"), marked(b"beacon")]);
    assert!(!sending.is_holding());
    assert!(sending.goes_in_turns());
}

#[test]
fn the_dm_for_a_link_that_is_gone_is_a_turn_on_a_port_with_no_link_under_a_master() {
    let mut sending = Sending::default();
    assert_eq!(said(sending.hear(turn(&[b"dm"], &[]))), [marked(b"dm")]);
    let going = sending.hand_over(leaving(b"beacon")).into_iter().collect();
    assert_eq!(said(going), [unmarked(b"beacon")]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Link {
    Down,
    Calling,
    Up,
    Releasing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Station {
    Us,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum LostLink {
    Unlisted,
    Listed,
    Polled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Arise,
    Csma,
    Call,
    Accept,
    Poll(Station),
    LoseAnother,
    PollStale,
    AnswerStale,
    LateDm,
    OtherAnswers,
    OtherEnds,
    TakeTurn,
    EndOurs,
    PassOver,
    Release,
    Forget,
    Idle,
}

const STEPS: [Step; 18] = [
    Step::Arise,
    Step::Csma,
    Step::Call,
    Step::Accept,
    Step::Poll(Station::Us),
    Step::Poll(Station::Other),
    Step::LoseAnother,
    Step::PollStale,
    Step::AnswerStale,
    Step::LateDm,
    Step::OtherAnswers,
    Step::OtherEnds,
    Step::TakeTurn,
    Step::EndOurs,
    Step::PassOver,
    Step::Release,
    Step::Forget,
    Step::Idle,
];

const FRAMES: [&[u8]; 3] = [b"1", b"2", b"3"];
const ANSWER: &[u8] = b"answer";

#[derive(Debug, Clone)]
struct Channel {
    link: Link,
    listed: bool,
    port: Sending,
    made: usize,
    owes: bool,
    lost: LostLink,
    opening: Option<Station>,
    ours: Option<Ours>,
    others: bool,
    modem: Vec<Bytes>,
    sent: Vec<Bytes>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Ours {
    ByCarrierSense,
    InTurn,
}

type Seen = (
    (Link, bool, usize, bool, LostLink, Option<Station>, Option<Ours>, bool),
    (usize, Vec<Bytes>, Vec<Bytes>, Vec<Bytes>),
);

impl Channel {
    fn quiet() -> Self {
        Self {
            link: Link::Down,
            listed: false,
            port: Sending::default(),
            made: 0,
            owes: false,
            lost: LostLink::Unlisted,
            opening: None,
            ours: None,
            others: false,
            modem: vec![],
            sent: vec![],
        }
    }

    fn seen(&self) -> Seen {
        let Self { link, listed, made, owes, lost, opening, ours, others, .. } = *self;
        let held = self.port.held.iter().map(|leaving| leaving.frame.clone()).collect();
        (
            (link, listed, made, owes, lost, opening, ours, others),
            (self.port.links_under_a_master, held, self.modem.clone(), self.sent.clone()),
        )
    }

    fn mastered(&self) -> bool {
        matches!(self.link, Link::Up | Link::Releasing)
    }

    fn is_quiet(&self) -> bool {
        self.ours.is_none() && !self.others
    }

    fn can_answer(&self) -> bool {
        self.owes && self.mastered() || self.lost == LostLink::Polled
    }

    fn may(&self, step: Step) -> bool {
        match step {
            Step::Arise => self.made < FRAMES.len(),
            Step::Csma => !self.modem.is_empty() && self.ours.is_none(),
            Step::Call => self.link == Link::Down,
            Step::Accept => {
                self.link == Link::Calling
                    && self.opening.is_none()
                    && self.is_quiet()
                    && self.modem.is_empty()
            }
            Step::Poll(station) => {
                self.opening.is_none()
                    && self.is_quiet()
                    && (station == Station::Other || self.listed)
            }
            Step::LoseAnother => self.lost == LostLink::Unlisted,
            Step::PollStale => {
                self.opening.is_none() && self.is_quiet() && self.lost != LostLink::Unlisted
            }
            Step::AnswerStale => {
                self.lost == LostLink::Polled
                    && self.opening == Some(Station::Us)
                    && self.ours.is_none()
            }
            Step::LateDm => {
                self.lost == LostLink::Polled
                    && !self.mastered()
                    && self.opening != Some(Station::Us)
                    && self.ours.is_none()
            }
            Step::OtherAnswers => self.opening == Some(Station::Other) && !self.others,
            Step::OtherEnds => self.others,
            Step::TakeTurn => self.owes && self.mastered() && self.ours.is_none(),
            Step::EndOurs => self.ours.is_some(),
            Step::PassOver => {
                self.opening == Some(Station::Us) && !self.can_answer() && self.ours.is_none()
            }
            Step::Release => self.link == Link::Up,
            Step::Forget => self.mastered() && self.listed && self.opening != Some(Station::Us),
            Step::Idle => self.mastered() && !self.listed && self.ours.is_none(),
        }
    }

    fn give_the_modem(&mut self, going: Vec<Departure>) {
        let (at_once, later): (Vec<_>, Vec<_>) =
            going.into_iter().partition(|going| going.skip_persistence);
        self.modem.extend(later.into_iter().map(|going| going.leaving.frame));
        if !at_once.is_empty() {
            self.ours = Some(Ours::InTurn);
            let frames = at_once.into_iter().map(|going| going.leaving.frame);
            self.sent.extend(frames.filter(|frame| frame != ANSWER));
        }
    }

    fn hears(&mut self, report: Report) {
        let going = self.port.hear(report);
        self.give_the_modem(going);
    }

    fn take(&mut self, step: Step) {
        match step {
            Step::Arise => {
                let going = self.port.hand_over(leaving(FRAMES[self.made]));
                self.made += 1;
                self.give_the_modem(going.into_iter().collect());
            }
            Step::Csma => {
                self.ours = Some(Ours::ByCarrierSense);
                self.sent.append(&mut self.modem);
            }
            Step::Call => self.link = Link::Calling,
            Step::Accept => {
                self.link = Link::Up;
                self.listed = true;
                self.hears(Report::MasterSpeaks);
            }
            Step::Poll(station) => {
                self.opening = Some(station);
                self.owes |= station == Station::Us;
            }
            Step::LoseAnother => self.lost = LostLink::Listed,
            Step::PollStale => {
                self.opening = Some(Station::Us);
                self.lost = LostLink::Polled;
            }
            Step::AnswerStale => {
                self.lost = LostLink::Unlisted;
                self.hears(turn(&[ANSWER], &[]));
            }
            Step::LateDm => {
                self.lost = LostLink::Unlisted;
                self.ours = Some(Ours::ByCarrierSense);
            }
            Step::OtherAnswers => self.others = true,
            Step::OtherEnds => {
                self.others = false;
                self.opening = self.opening.filter(|&station| station != Station::Other);
            }
            Step::TakeTurn => {
                self.owes = false;
                self.hears(turn(&[ANSWER], &[]));
                if self.link == Link::Releasing {
                    self.link = Link::Down;
                    self.listed = false;
                    self.hears(Report::MasterGone);
                }
            }
            Step::EndOurs => {
                if self.ours.take() == Some(Ours::InTurn) {
                    self.opening = self.opening.filter(|&station| station != Station::Us);
                }
            }
            Step::PassOver => self.opening = None,
            Step::Release => self.link = Link::Releasing,
            Step::Forget => self.listed = false,
            Step::Idle => {
                self.link = Link::Down;
                self.owes = false;
                self.hears(Report::MasterGone);
            }
        }
    }

    fn only_in_turn(&self) -> bool {
        let ours = self.ours.filter(|_| self.mastered());
        ours.is_none_or(|ours| ours == Ours::InTurn && self.opening == Some(Station::Us))
    }

    fn no_collision(&self) -> bool {
        !self.mastered() || self.ours.is_none() || !self.others
    }

    fn gate_matches(&self) -> bool {
        self.port.goes_in_turns() == self.mastered()
    }

    fn has_answered_if_polled(&self, next: &Self) -> bool {
        let stops_waiting = self.opening == Some(Station::Us) && next.opening != Some(Station::Us);
        !stops_waiting || self.ours == Some(Ours::InTurn)
    }

    fn all_is_sent(mut self) -> bool {
        const FAIR: [Step; 10] = [
            Step::EndOurs,
            Step::OtherEnds,
            Step::OtherAnswers,
            Step::Csma,
            Step::Arise,
            Step::TakeTurn,
            Step::AnswerStale,
            Step::LateDm,
            Step::Idle,
            Step::Poll(Station::Us),
        ];
        let done = |channel: &Self| {
            let mut sent = channel.sent.clone();
            sent.sort();
            sent == FRAMES
        };
        for _ in 0..64 {
            if done(&self) {
                return true;
            }
            let Some(step) = FAIR.into_iter().find(|&step| self.may(step)) else {
                return false;
            };
            self.take(step);
        }
        false
    }
}

#[test]
fn every_run_of_the_model_keeps_to_the_masters_turns_answers_its_polls_and_sends_everything() {
    let mut seen = HashSet::new();
    let mut ahead = vec![Channel::quiet()];
    while let Some(channel) = ahead.pop() {
        if !seen.insert(channel.seen()) {
            continue;
        }
        assert!(channel.only_in_turn(), "OnlyInTurn: {channel:?}");
        assert!(channel.no_collision(), "NoCollision: {channel:?}");
        assert!(channel.gate_matches(), "GateMatches: {channel:?}");
        assert!(channel.clone().all_is_sent(), "AllIsSent: {channel:?}");
        for step in STEPS.into_iter().filter(|&step| channel.may(step)) {
            let mut next = channel.clone();
            next.take(step);
            assert!(
                channel.has_answered_if_polled(&next),
                "PollsAreAnswered: {step:?} from {channel:?}"
            );
            ahead.push(next);
        }
    }
}
