// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use jiff::civil::Date;
use proptest::prelude::*;
use prost::Message as _;
use urf::station::Callsign;
use urf_mail::message;
use urf_mail::message::testing::{entry, header};

use super::*;

fn over_the_wire<M: prost::Message + Default>(message: &M) -> M {
    M::decode(message.encode_to_vec().as_slice()).unwrap()
}

fn when() -> impl Strategy<Value = Timestamp> {
    (0i64..4_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(secs, nanos)| Timestamp::new(secs, nanos).unwrap())
}

fn call() -> impl Strategy<Value = Callsign> {
    "[KNW][0-9][A-Z]{1,3}".prop_map(|call| call.parse::<Callsign>().unwrap())
}

fn kinds() -> impl Strategy<Value = Kind> {
    prop::sample::select(vec![Kind::Delivered, Kind::Forwarded, Kind::Rejected, Kind::Returned])
}

fn acts() -> impl Strategy<Value = Act> {
    prop_oneof![
        Just(Act::Tagged),
        Just(Act::Untagged),
        Just(Act::Claimed),
        Just(Act::Unclaimed),
        (kinds(), "[!-~]([ -~]{0,30}[!-~])?").prop_map(|(kind, line)| {
            Act::Disposed(Disposition { kind, line: Line::parse(line).unwrap() })
        }),
        Just(Act::Done),
    ]
}

fn day() -> impl Strategy<Value = Date> {
    (1970i16..2100, 1i8..=12, 1i8..=28).prop_map(|(y, m, d)| jiff::civil::date(y, m, d))
}

fn periods() -> impl Strategy<Value = Period> {
    (day(), day()).prop_map(|(a, b)| Period::new(a.min(b), a.max(b)).unwrap())
}

fn backlogs() -> impl Strategy<Value = Backlog> {
    (1usize..1 << 30, when()).prop_map(|(count, oldest)| Backlog { count, oldest })
}

fn tallies() -> impl Strategy<Value = Tally> {
    any::<[u16; 4]>().prop_map(|counts| {
        let [delivered, forwarded, rejected, returned] = counts.map(usize::from);
        Tally { delivered, forwarded, rejected, returned }
    })
}

fn work() -> impl Strategy<Value = Handled> {
    (call(), any::<[u16; 3]>(), tallies()).prop_map(|(handler, counts, noted)| {
        let [claimed, unclaimed, done] = counts.map(usize::from);
        Handled { handler, claimed, unclaimed, done, noted }
    })
}

fn reports() -> impl Strategy<Value = Report> {
    let claims = (call(), backlogs()).prop_map(|(handler, backlog)| Claims { handler, backlog });
    (
        prop::option::of(backlogs()),
        prop::collection::vec(claims, 0..3),
        periods(),
        any::<[u16; 2]>(),
        tallies(),
        prop::collection::vec(work(), 0..3),
    )
        .prop_map(|(unclaimed, claims, period, counts, done, handlers)| {
            let [received, forwarded] = counts.map(usize::from);
            Report { unclaimed, claims, period, received, forwarded, done, handlers }
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_step_reads_back_as_it_was(at in when(), handler in call(), act in acts()) {
        let sent = Step { at, handler, act };
        prop_assert_eq!(read_step(over_the_wire(&step(&sent))), Ok(sent));
    }

    #[test]
    fn every_radiogram_reads_back_as_it_was(
        claim in prop::option::of((call(), when())),
        last in prop::option::of(kinds()),
    ) {
        let now = urf_mail::message::testing::NOW;
        let listed = entry("19147/1", header(1, message::Type::Traffic, "W1AW", "19147", "x", now));
        let claim = claim.map(|(by, since)| Claim { by, since });
        let sent = Radiogram { entry: listed, claim, last };
        prop_assert_eq!(read_radiogram(over_the_wire(&radiogram(&sent))), Ok(sent));
    }

    #[test]
    fn every_report_reads_back_as_it_was(sent in reports()) {
        prop_assert_eq!(read_report(over_the_wire(&report(&sent))), Ok(sent));
    }

    #[test]
    fn no_bytes_that_decode_panic_a_reader(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        if let Ok(message) = v1::Act::decode(bytes.as_slice()) {
            let _ = read_act(Some(message));
        }
        if let Ok(message) = v1::Step::decode(bytes.as_slice()) {
            let _ = read_step(message);
        }
        if let Ok(message) = v1::Radiogram::decode(bytes.as_slice()) {
            let _ = read_radiogram(message);
        }
        if let Ok(message) = v1::MakeReportReply::decode(bytes.as_slice()) {
            let _ = read_report(message);
        }
    }
}

#[test]
fn an_act_that_is_absent_or_has_no_kind_or_line_is_refused_with_the_field_at_fault() {
    let refused = |act| read_act(act).unwrap_err().to_string();
    let disposed = |kind, line: &str| {
        let disposed = v1::Disposed { kind, line: line.into() };
        Some(v1::Act { act: Some(v1::act::Act::Disposed(disposed)) })
    };
    assert_eq!(refused(None), "act: is absent");
    assert_eq!(refused(Some(v1::Act { act: None })), "act: is absent");
    assert_eq!(refused(disposed(0, "by telephone")), "act.disposed.kind: is absent");
    assert_eq!(refused(disposed(9, "by telephone")), "act.disposed.kind: is absent");
    assert_eq!(refused(disposed(1, " ")), "act.disposed.line: is not a line of text");
}

#[test]
fn a_period_that_runs_backwards_or_lacks_a_day_is_refused() {
    let refused = |period| read_period(period).unwrap_err().to_string();
    let day = |day| Some(v1::Date { year: 2026, month: 11, day });
    assert_eq!(refused(None), "period: is absent");
    assert_eq!(refused(Some(v1::Period { first: None, last: day(1) })), "period.first: is absent");
    assert_eq!(refused(Some(v1::Period { first: day(1), last: None })), "period.last: is absent");
    assert_eq!(
        refused(Some(v1::Period { first: day(31), last: day(1) })),
        "period.first: 2026-11-31 is not a date"
    );
    assert_eq!(
        refused(Some(v1::Period { first: day(2), last: day(1) })),
        "period: 2026-11-02 to 2026-11-01 runs backwards"
    );
}
