// SPDX-License-Identifier: ISC

use jiff::civil::date;
use messagesd_client::traffic::Disposition;
use urf::station::testing::who;
use urf_mail::message::testing::{entry, header};

use super::*;

fn when(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn step(at: &str, handler: &str, act: Act) -> Step {
    Step { at: when(at), handler: who(handler), act }
}

fn noted(kind: Kind) -> Act {
    Act::Disposed(Disposition { kind, line: "by telephone".parse().unwrap() })
}

fn handler(callsign: &str) -> Handler {
    Handler { callsign: who(callsign), sysop: false }
}

fn after(acts: &[(&str, Act)]) -> State {
    let steps: Vec<Step> = acts
        .iter()
        .map(|(handler, act)| step("2026-11-05T12:00:00Z", handler, act.clone()))
        .collect();
    State::after(&steps)
}

fn on(state: State) -> Standing {
    Standing { radiogram: true, waiting: !state.done, state }
}

#[test]
fn the_last_steps_make_the_state_of_a_radiogram() {
    let claim = Some(Claim { by: who("W1AW"), since: when("2026-11-05T12:00:00Z") });
    assert_eq!(after(&[]), State { claim: None, last: None, done: false });
    assert_eq!(after(&[("W1AW", Act::Claimed)]), State { claim, last: None, done: false });

    let mut acts = vec![("W1AW", Act::Claimed), ("W1AW", noted(Kind::Forwarded))];
    assert_eq!(after(&acts), State { claim, last: Some(Kind::Forwarded), done: false });
    acts.push(("W1AW", Act::Unclaimed));
    assert_eq!(after(&acts), State { claim: None, last: Some(Kind::Forwarded), done: false });
    acts.extend([("K1ABC", Act::Claimed), ("K1ABC", noted(Kind::Returned)), ("K1ABC", Act::Done)]);
    assert_eq!(after(&acts), State { claim: None, last: Some(Kind::Returned), done: true });
    acts.extend([("K1ABC", Act::Untagged), ("K1ABC", Act::Tagged)]);
    assert_eq!(after(&acts), State { claim: None, last: None, done: false });
}

#[test]
fn each_act_is_allowed_or_refused_by_the_state_of_the_radiogram() {
    let unclaimed = after(&[]);
    let mine = after(&[("W1AW", Act::Claimed)]);
    let mine_noted = after(&[("W1AW", Act::Claimed), ("W1AW", noted(Kind::Delivered))]);
    let anothers = after(&[("K1ABC", Act::Claimed)]);
    let done = after(&[
        ("W1AW", Act::Claimed),
        ("W1AW", noted(Kind::Delivered)),
        ("W1AW", Act::Done),
    ]);
    let k1abc = Refused::ClaimedBy(who("K1ABC"));
    let w1aw = Refused::ClaimedBy(who("W1AW"));
    let delivered = noted(Kind::Delivered);
    for (state, act, answer) in [
        (unclaimed, Act::Tagged, Err(Refused::TaggedAlready)),
        (unclaimed, Act::Untagged, Ok(())),
        (unclaimed, Act::Claimed, Ok(())),
        (unclaimed, Act::Unclaimed, Err(Refused::NotClaimed)),
        (unclaimed, delivered.clone(), Err(Refused::NotClaimed)),
        (unclaimed, Act::Done, Err(Refused::NotClaimed)),
        (mine, Act::Untagged, Ok(())),
        (mine, Act::Claimed, Err(w1aw)),
        (mine, Act::Unclaimed, Ok(())),
        (mine, delivered.clone(), Ok(())),
        (mine, Act::Done, Err(Refused::NoDisposition)),
        (mine_noted, delivered.clone(), Ok(())),
        (mine_noted, Act::Done, Ok(())),
        (anothers, Act::Untagged, Err(k1abc)),
        (anothers, Act::Claimed, Err(k1abc)),
        (anothers, Act::Unclaimed, Err(k1abc)),
        (anothers, delivered.clone(), Err(k1abc)),
        (anothers, Act::Done, Err(k1abc)),
        (done, Act::Tagged, Err(Refused::TaggedAlready)),
        (done, Act::Untagged, Ok(())),
        (done, Act::Claimed, Err(Refused::Done)),
        (done, Act::Unclaimed, Err(Refused::Done)),
        (done, delivered, Err(Refused::Done)),
        (done, Act::Done, Err(Refused::Done)),
    ] {
        assert_eq!(permit(&handler("W1AW"), &act, &on(state)), answer, "{act:?} on {state:?}");
    }
}

#[test]
fn the_sysop_can_unclaim_and_untag_what_another_handler_has_claimed_and_do_nothing_else_to_it() {
    let sysop = Handler { callsign: who("N7LEM"), sysop: true };
    let claimed = on(after(&[("K1ABC", Act::Claimed), ("K1ABC", noted(Kind::Delivered))]));
    let k1abc = Err(Refused::ClaimedBy(who("K1ABC")));
    assert_eq!(permit(&sysop, &Act::Unclaimed, &claimed), Ok(()));
    assert_eq!(permit(&sysop, &Act::Untagged, &claimed), Ok(()));
    assert_eq!(permit(&sysop, &Act::Claimed, &claimed), k1abc);
    assert_eq!(permit(&sysop, &noted(Kind::Returned), &claimed), k1abc);
    assert_eq!(permit(&sysop, &Act::Done, &claimed), k1abc);
    let unclaimed = on(after(&[]));
    assert_eq!(permit(&sysop, &Act::Unclaimed, &unclaimed), Err(Refused::NotClaimed));
}

#[test]
fn a_disposition_that_an_earlier_handler_noted_is_enough_to_finish_with() {
    let state = after(&[
        ("K1ABC", Act::Claimed),
        ("K1ABC", noted(Kind::Forwarded)),
        ("K1ABC", Act::Unclaimed),
        ("W1AW", Act::Claimed),
    ]);
    assert_eq!(permit(&handler("W1AW"), &Act::Done, &on(state)), Ok(()));
}

#[test]
fn a_message_that_is_no_radiogram_can_only_be_tagged() {
    let mail = Standing { radiogram: false, waiting: false, state: State::default() };
    assert_eq!(permit(&handler("W1AW"), &Act::Tagged, &mail), Ok(()));
    for act in [
        Act::Untagged,
        Act::Claimed,
        Act::Unclaimed,
        noted(Kind::Rejected),
        Act::Done,
    ] {
        assert_eq!(permit(&handler("W1AW"), &act, &mail), Err(Refused::NotARadiogram), "{act:?}");
    }
}

#[test]
fn a_radiogram_that_is_queued_for_a_partner_is_not_claimed() {
    let away = Standing { radiogram: true, waiting: false, state: State::default() };
    assert_eq!(permit(&handler("W1AW"), &Act::Claimed, &away), Err(Refused::NotWaiting));
}

fn waiting(id: u32, created: &str, claim: Option<&str>) -> Radiogram {
    let created = when(created);
    Radiogram {
        entry: entry(
            &format!("19147/{id}"),
            header(id, message::Type::Traffic, "W1AW", "19147", "Philadelphia", created),
        ),
        claim: claim.map(|by| Claim { by: who(by), since: when("2026-12-02T00:00:00Z") }),
        last: None,
    }
}

fn november() -> Period {
    Period::new(date(2026, 11, 1), date(2026, 11, 30)).unwrap()
}

#[test]
fn a_month_worked_by_hand_is_counted_as_the_hand_counts_it() {
    let one = message::Id(1);
    let two = message::Id(2);
    let three = message::Id(3);
    let four = message::Id(4);
    let steps = [
        (one, step("2026-10-31T23:00:00Z", "W1AW", Act::Claimed)),
        (one, step("2026-11-01T09:00:00Z", "W1AW", noted(Kind::Delivered))),
        (one, step("2026-11-01T09:01:00Z", "W1AW", Act::Done)),
        (two, step("2026-11-03T10:00:00Z", "K1ABC", Act::Claimed)),
        (two, step("2026-11-03T19:00:00Z", "K1ABC", noted(Kind::Forwarded))),
        (two, step("2026-11-05T19:00:00Z", "K1ABC", Act::Unclaimed)),
        (two, step("2026-11-06T08:00:00Z", "W1AW", Act::Claimed)),
        (two, step("2026-11-07T08:00:00Z", "W1AW", noted(Kind::Returned))),
        (two, step("2026-11-07T08:05:00Z", "W1AW", Act::Done)),
        (three, step("2026-11-10T00:00:00Z", "N7LEM", Act::Tagged)),
        (three, step("2026-11-10T10:00:00Z", "K1ABC", Act::Claimed)),
        (three, step("2026-11-11T10:00:00Z", "K1ABC", noted(Kind::Rejected))),
        (three, step("2026-11-30T23:59:59Z", "K1ABC", Act::Done)),
        (four, step("2026-11-29T12:00:00Z", "K1ABC", Act::Claimed)),
        (four, step("2026-12-01T00:00:00Z", "K1ABC", noted(Kind::Delivered))),
        (four, step("2026-12-01T00:00:01Z", "K1ABC", Act::Done)),
    ];
    let arrived = |created: &str, forwarded: Option<&str>| Arrival {
        created: when(created),
        forwarded_at: forwarded.map(when),
    };
    let arrivals = [
        arrived("2026-10-30T12:00:00Z", None),
        arrived("2026-11-02T12:00:00Z", None),
        arrived("2026-11-09T12:00:00Z", None),
        arrived("2026-11-28T12:00:00Z", None),
        arrived("2026-10-31T12:00:00Z", Some("2026-11-01T06:00:00Z")),
        arrived("2026-11-20T12:00:00Z", Some("2026-11-20T13:00:00Z")),
        arrived("2026-11-30T12:00:00Z", Some("2026-12-01T06:00:00Z")),
    ];
    let queue = [
        waiting(8, "2026-12-01T08:00:00Z", None),
        waiting(9, "2026-11-29T08:00:00Z", None),
        waiting(10, "2026-11-28T08:00:00Z", Some("W1AW")),
        waiting(11, "2026-11-30T08:00:00Z", Some("K1ABC")),
        waiting(12, "2026-11-27T08:00:00Z", Some("W1AW")),
    ];

    assert_eq!(
        report(&queue, &arrivals, &steps, november()),
        Report {
            unclaimed: Some(Backlog { count: 2, oldest: when("2026-11-29T08:00:00Z") }),
            claims: vec![
                Claims {
                    handler: who("K1ABC"),
                    backlog: Backlog { count: 1, oldest: when("2026-11-30T08:00:00Z") },
                },
                Claims {
                    handler: who("W1AW"),
                    backlog: Backlog { count: 2, oldest: when("2026-11-27T08:00:00Z") },
                },
            ],
            period: november(),
            received: 5,
            forwarded: 2,
            done: Tally { delivered: 1, forwarded: 0, rejected: 1, returned: 1 },
            handlers: vec![
                Handled {
                    handler: who("K1ABC"),
                    claimed: 3,
                    unclaimed: 1,
                    done: 1,
                    noted: Tally { delivered: 0, forwarded: 1, rejected: 1, returned: 0 },
                },
                Handled {
                    handler: who("W1AW"),
                    claimed: 1,
                    unclaimed: 0,
                    done: 2,
                    noted: Tally { delivered: 1, forwarded: 0, rejected: 0, returned: 1 },
                },
            ],
        }
    );
}
