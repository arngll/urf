// SPDX-License-Identifier: MIT

//! Two AX.25 links, N7LEM calling NJ7P, joined by a channel that
//! loses and repeats frames but keeps each direction in order, as a
//! radio channel does, and driven through random schedules of writes,
//! deliveries and timer expiries.  Whatever the schedule, NJ7P hands
//! its session an in-order run of what N7LEM's session wrote, nothing
//! repeated, and neither side holds more frames outstanding than its
//! window: the safety properties of docs/formal/ax25_connected.tla,
//! checked on the code itself.  Left to run on a channel that has
//! stopped losing frames, everything written arrives unless a side
//! gave up.

use std::collections::VecDeque;
use std::num::NonZeroU32;

use bytes::Bytes;
use proptest::prelude::*;

use super::frame::{Frame, Pid};
use super::link::{Event, Link};
use super::state::{Disconnected, Effects, Indication, LinkContext, NegotiatedParams, Version};
use crate::timers::TimerChange;
use crate::{station, strategy};

/// One end: its link, the timers it has running, what its session
/// has written that the link has not yet taken, what its session has
/// been handed, and whether its link was ever reset or lost.
struct End {
    ctx: LinkContext,
    link: Link,
    running: [bool; 4],
    held: VecDeque<Bytes>,
    refused: Option<Bytes>,
    delivered: Vec<u32>,
    reset: bool,
}

const T1: usize = 0;
const T2: usize = 1;
const T3: usize = 2;
const LIFETIME: usize = 3;

impl End {
    fn new(local: &str, remote: &str, version: Version, params: NegotiatedParams) -> Self {
        let id = |call: &str| station::Id::try_from(call).expect("a station");
        let mut ctx = LinkContext::new(
            id(local),
            id(remote),
            params,
            NonZeroU32::new(1200).expect("a baud rate"),
        );
        ctx.version = version;
        Self {
            ctx,
            link: Link::Disconnected(Disconnected),
            running: [false; 4],
            held: VecDeque::new(),
            refused: None,
            delivered: Vec::new(),
            reset: false,
        }
    }

    /// Hand the link `event`, then let the session take what arrived;
    /// what goes on the air is returned.
    fn handle(&mut self, event: Event) -> Vec<Frame> {
        let link = std::mem::replace(&mut self.link, Link::Disconnected(Disconnected));
        let (link, effects) = link.handle(&mut self.ctx, event);
        self.link = link;
        let mut out = self.apply(effects);
        while let Some(connected) = self.link.connected_mut() {
            let Some((_, data, effects)) = connected.take_rx_data(&self.ctx) else {
                break;
            };
            self.delivered.push(number(&data));
            out.extend(self.apply(effects));
        }
        out.extend(self.link.take_frames());
        out
    }

    /// Offer the link what the session has written, oldest first,
    /// while it is connected and not recovering and takes it, as the link thread does.
    fn offer(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        while matches!(self.link, Link::Connected(_)) {
            let Some(piece) = self.held.pop_front() else {
                break;
            };
            out.extend(self.handle(Event::DataRequest(Pid::NoLayer3, piece)));
            if let Some(piece) = self.refused.take() {
                self.held.push_front(piece);
                break;
            }
        }
        out
    }

    fn apply(&mut self, effects: Effects) -> Vec<Frame> {
        for (slot, change) in [
            (T1, effects.timers.t1),
            (T2, effects.timers.t2),
            (T3, effects.timers.t3),
            (LIFETIME, effects.timers.lifetime),
        ] {
            if let Some(change) = change {
                self.running[slot] = matches!(change, TimerChange::Start(_));
            }
        }
        for indication in &effects.indications {
            match indication {
                Indication::Disconnect { .. } | Indication::Error { .. } => self.reset = true,
                Indication::Data { data, .. } => self.delivered.push(number(data)),
                Indication::DataRequestRejected { data, .. } => {
                    self.refused = Some(data.clone());
                }
                _ => {}
            }
        }
        effects.transmit
    }
}

/// The number written in a piece, which is how the receiver's
/// order is checked against the sender's.
fn number(data: &Bytes) -> u32 {
    u32::from_be_bytes(data[..4].try_into().expect("four bytes"))
}

/// What the schedule does next.
#[derive(Debug, Clone)]
enum Step {
    /// The caller's session writes its next piece.
    Write,
    /// The channel delivers the oldest frame in flight to the caller
    /// (true) or the called (false).
    Deliver(bool),
    /// The channel loses that frame.
    Drop(bool),
    /// The channel delivers that frame and keeps it in flight, to be
    /// delivered again.
    Duplicate(bool),
    /// A running timer at the caller (true) or the called (false) ends.
    Expire(bool, usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => Just(Step::Write),
        6 => any::<bool>().prop_map(Step::Deliver),
        1 => any::<bool>().prop_map(Step::Drop),
        1 => any::<bool>().prop_map(Step::Duplicate),
        2 => (any::<bool>(), 0..4usize).prop_map(|(caller, timer)| Step::Expire(caller, timer)),
    ]
}

/// Run `steps` between two ends set up as `version` and `params` say,
/// checking the invariants after each.
fn run(steps: &[Step], version: Version, params: NegotiatedParams) -> Result<(), TestCaseError> {
    let window = usize::from(params.window_size.get());
    let mut caller = End::new("N7LEM", "NJ7P", version, params);
    let mut called = End::new("NJ7P", "N7LEM", version, params);
    // The channel: frames in flight, and which end each is for.
    let mut air: Vec<(bool, Frame)> = caller
        .handle(Event::ConnectRequest)
        .into_iter()
        .map(|frame| (false, frame))
        .collect();
    let mut written: Vec<u32> = Vec::new();
    let mut next = 0u32;
    for step in steps {
        let (from_caller, frames) = match step {
            Step::Write => {
                caller
                    .held
                    .push_back(Bytes::copy_from_slice(&next.to_be_bytes()));
                written.push(next);
                next += 1;
                (true, caller.offer())
            }
            Step::Deliver(to) | Step::Duplicate(to) => {
                let Some(i) = air.iter().position(|(to_caller, _)| to_caller == to) else {
                    continue;
                };
                let frame = if matches!(step, Step::Duplicate(_)) {
                    air[i].1.clone()
                } else {
                    air.remove(i).1
                };
                let end = if *to { &mut caller } else { &mut called };
                (*to, end.handle(Event::FrameReceived(frame)))
            }
            Step::Drop(to) => {
                if let Some(i) = air.iter().position(|(to_caller, _)| to_caller == to) {
                    air.remove(i);
                }
                continue;
            }
            Step::Expire(at_caller, timer) => {
                let end = if *at_caller { &mut caller } else { &mut called };
                if !end.running[*timer] {
                    continue;
                }
                end.running[*timer] = false;
                let event = match *timer {
                    T1 => Event::T1Expired,
                    T2 => Event::T2Expired,
                    T3 => Event::T3Expired,
                    _ => Event::LifetimeExpired,
                };
                (*at_caller, end.handle(event))
            }
        };
        air.extend(frames.into_iter().map(|frame| (!from_caller, frame)));
        air.extend(caller.offer().into_iter().map(|frame| (false, frame)));
        // What was handed over came in the order written, once each.
        prop_assert!(
            called.delivered.windows(2).all(|w| w[0] < w[1]),
            "out of order or repeated: {:?}",
            called.delivered
        );
        prop_assert!(called.delivered.iter().all(|n| written.contains(n)));
        // With no reset on either side, nothing was skipped either.
        if !caller.reset && !called.reset {
            prop_assert_eq!(&called.delivered[..], &written[..called.delivered.len()]);
        }
        // Neither side has more outstanding than its window.
        prop_assert!(usize::from(caller.link.outstanding()) <= window);
        prop_assert!(usize::from(called.link.outstanding()) <= window);
    }
    // Once the channel stops losing frames and the timers are left to
    // run, everything written arrives, unless a side gave up.
    for _ in 0..64 {
        settle(&mut caller, &mut called, &mut air);
        let Some((at_caller, end)) = [(true, &mut caller), (false, &mut called)]
            .into_iter()
            .find(|(_, end)| end.running[T1])
        else {
            break;
        };
        end.running[T1] = false;
        air.extend(
            end.handle(Event::T1Expired)
                .into_iter()
                .map(|frame| (!at_caller, frame)),
        );
    }
    if !caller.reset && !called.reset {
        prop_assert_eq!(called.delivered, written);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_v20_link_delivers_in_order_once_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, Version::V20, NegotiatedParams::v2_0_defaults())?;
    }

    #[test]
    fn a_v22_link_negotiated_to_mod128_delivers_in_order_once_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, Version::V22, NegotiatedParams::defaults_at(super::frame::Modulus::Mod128))?;
    }
}

/// Pass everything in flight, oldest first, until the air is quiet,
/// ending any T2 that holds an acknowledgment back.
fn settle(caller: &mut End, called: &mut End, air: &mut Vec<(bool, Frame)>) {
    for _ in 0..1000 {
        air.extend(caller.offer().into_iter().map(|f| (false, f)));
        if air.is_empty() {
            for (at_caller, end) in [(true, &mut *caller), (false, &mut *called)] {
                if end.running[T2] {
                    end.running[T2] = false;
                    air.extend(
                        end.handle(Event::T2Expired)
                            .into_iter()
                            .map(|f| (!at_caller, f)),
                    );
                }
            }
            if air.is_empty() {
                return;
            }
        }
        let (to_caller, frame) = air.remove(0);
        let end = if to_caller {
            &mut *caller
        } else {
            &mut *called
        };
        air.extend(
            end.handle(Event::FrameReceived(frame))
                .into_iter()
                .map(|f| (!to_caller, f)),
        );
    }
    panic!("the air never went quiet");
}

/// On a channel that loses nothing, every piece written arrives, in
/// order: the pair connects and moves data at either modulus.
#[test]
fn a_clean_channel_delivers_every_piece_written() {
    for (version, params) in [
        (Version::V20, NegotiatedParams::v2_0_defaults()),
        (
            Version::V22,
            NegotiatedParams::defaults_at(super::frame::Modulus::Mod128),
        ),
    ] {
        let mut caller = End::new("N7LEM", "NJ7P", version, params);
        let mut called = End::new("NJ7P", "N7LEM", version, params);
        let mut air: Vec<(bool, Frame)> = caller
            .handle(Event::ConnectRequest)
            .into_iter()
            .map(|frame| (false, frame))
            .collect();
        settle(&mut caller, &mut called, &mut air);
        for n in 0..10u32 {
            caller
                .held
                .push_back(Bytes::copy_from_slice(&n.to_be_bytes()));
            settle(&mut caller, &mut called, &mut air);
        }
        assert_eq!(
            called.delivered,
            (0..10).collect::<Vec<u32>>(),
            "{version:?}"
        );
    }
}
