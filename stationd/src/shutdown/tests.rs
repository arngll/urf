// SPDX-License-Identifier: ISC

use std::time::Duration;

use super::{Outcome, Step};

const LEFT: Duration = Duration::from_secs(42);
const NONE: Duration = Duration::ZERO;

#[test]
fn each_step_follows_from_the_last_what_came_of_it_and_the_time_left() {
    use Outcome::{Done, Empty, Hurried, Skipped};
    use Step::{
        Announce, EndCallers, QuiesceMessagesd, QuiescePacketd, StopPrograms, TakeNoMore, Wait,
    };
    for (step, outcome, left, expected) in [
        (Announce, Done, LEFT, Some(TakeNoMore)),
        (Announce, Done, NONE, Some(TakeNoMore)),
        (Announce, Skipped, LEFT, Some(TakeNoMore)),
        (Announce, Hurried, LEFT, Some(EndCallers)),
        (TakeNoMore, Done, LEFT, Some(Wait(LEFT))),
        (TakeNoMore, Done, NONE, Some(EndCallers)),
        (TakeNoMore, Empty, LEFT, Some(EndCallers)),
        (TakeNoMore, Skipped, LEFT, Some(EndCallers)),
        (TakeNoMore, Hurried, LEFT, Some(EndCallers)),
        (Wait(LEFT), Empty, LEFT, Some(EndCallers)),
        (Wait(LEFT), Done, NONE, Some(EndCallers)),
        (Wait(LEFT), Skipped, LEFT, Some(EndCallers)),
        (Wait(LEFT), Hurried, LEFT, Some(EndCallers)),
        (EndCallers, Done, NONE, Some(QuiesceMessagesd)),
        (EndCallers, Skipped, LEFT, Some(QuiesceMessagesd)),
        (EndCallers, Hurried, LEFT, Some(QuiesceMessagesd)),
        (QuiesceMessagesd, Done, NONE, Some(QuiescePacketd)),
        (QuiesceMessagesd, Skipped, LEFT, Some(QuiescePacketd)),
        (QuiesceMessagesd, Hurried, LEFT, Some(QuiescePacketd)),
        (QuiescePacketd, Done, NONE, Some(StopPrograms)),
        (QuiescePacketd, Skipped, LEFT, Some(StopPrograms)),
        (QuiescePacketd, Hurried, LEFT, Some(StopPrograms)),
        (StopPrograms, Done, NONE, None),
        (StopPrograms, Skipped, LEFT, None),
        (StopPrograms, Hurried, LEFT, None),
    ] {
        assert_eq!(step.after(outcome, left), expected, "{step:?} {outcome:?} {left:?}");
    }
}

#[test]
fn the_announcement_names_the_station_and_the_time_there_is() {
    let n7lem = urf::types::station::Id::parse("N7LEM").unwrap();
    for (grace, expected) in [
        (Duration::from_secs(60), "\n*** N7LEM: the station is shutting down in 1m\n"),
        (Duration::from_secs(90), "\n*** N7LEM: the station is shutting down in 1m 30s\n"),
        (Duration::ZERO, "\n*** N7LEM: the station is shutting down now\n"),
    ] {
        assert_eq!(super::announcement(&n7lem, grace), expected);
    }
}
