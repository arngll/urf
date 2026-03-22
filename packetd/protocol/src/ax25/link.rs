//! Runtime dispatch envelope for the AX.25 data-link state machine.
//!
//! The protocol crate's state types use the typestate pattern — each state is
//! a distinct Rust type with compile-time safe transitions.  This module wraps
//! them in a `Link` enum for runtime dispatch by the port thread.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use bytes::Bytes;
use smallvec::{SmallVec, smallvec};

use super::state::{
    AwaitingConnection, AwaitingConnectionDmResult, AwaitingConnectionT1Result, AwaitingRelease,
    AwaitingReleaseT1Result, Connected, Disconnected, Indication, LinkContext, Output,
    TimerRecovery, TimerRecoveryT1Result,
};
use super::{ControlField, Frame, UnnumberedKind};

/// Runtime state of an AX.25 data link.
pub enum Link {
    Disconnected(Disconnected),
    AwaitingConnection(AwaitingConnection),
    AwaitingRelease(AwaitingRelease),
    Connected(Connected),
    TimerRecovery(TimerRecovery),
}

/// Events that can be delivered to a data link.
pub enum Event {
    /// Upper layer requests a connection.
    ConnectRequest,
    /// Upper layer requests disconnect.
    DisconnectRequest,
    /// Upper layer wants to send data.
    DataRequest(Bytes),
    /// A frame was received from the radio port.
    FrameReceived(Frame),
    /// T1 timer expired.
    T1Expired,
    /// T2 timer expired (delayed acknowledgment).
    T2Expired,
    /// T3 timer expired (idle link supervision).
    T3Expired,
}

impl Link {
    /// Dispatch an event to the current state, returning the new state
    /// and any output actions.
    pub fn handle(self, ctx: &mut LinkContext, event: Event) -> (Link, SmallVec<[Output; 4]>) {
        match (self, event) {
            // --- Disconnected ---
            (Link::Disconnected(s), Event::ConnectRequest) => {
                let (next, out) = s.on_connect_request(ctx);
                (Link::AwaitingConnection(next), out)
            }
            (Link::Disconnected(s), Event::FrameReceived(frame)) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Sabm,
                    ..
                } => {
                    let (next, out) = s.on_sabm(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } => {
                    let (next, out) = s.on_sabme(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                } => {
                    let (next, out) = s.on_disc(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Ui,
                    ..
                } => {
                    let (next, out) = s.on_ui(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                _ => (Link::Disconnected(s), smallvec![]),
            },

            // --- AwaitingConnection ---
            (Link::AwaitingConnection(s), Event::FrameReceived(frame)) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => {
                    let (next, out) = s.on_ua(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => match s.on_dm(ctx, &frame) {
                    AwaitingConnectionDmResult::Fallback(next, out) => {
                        (Link::AwaitingConnection(next), out)
                    }
                    AwaitingConnectionDmResult::Disconnected(next, out) => {
                        (Link::Disconnected(next), out)
                    }
                },
                _ => (Link::AwaitingConnection(s), smallvec![]),
            },
            (Link::AwaitingConnection(s), Event::T1Expired) => match s.on_t1_expired(ctx) {
                AwaitingConnectionT1Result::Retry(next, out) => {
                    (Link::AwaitingConnection(next), out)
                }
                AwaitingConnectionT1Result::GiveUp(next, out) => (Link::Disconnected(next), out),
            },

            // --- AwaitingRelease ---
            (Link::AwaitingRelease(s), Event::FrameReceived(frame)) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => {
                    let (next, out) = s.on_ua(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => {
                    let (next, out) = s.on_dm(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                _ => (Link::AwaitingRelease(s), smallvec![]),
            },
            (Link::AwaitingRelease(s), Event::T1Expired) => match s.on_t1_expired(ctx) {
                AwaitingReleaseT1Result::Retry(next, out) => (Link::AwaitingRelease(next), out),
                AwaitingReleaseT1Result::GiveUp(next, out) => (Link::Disconnected(next), out),
            },

            // --- Connected ---
            (Link::Connected(mut s), Event::FrameReceived(frame)) => {
                match frame.control {
                    ControlField::I { .. } => {
                        let out = s.on_i_frame(ctx, &frame);
                        (Link::Connected(s), out)
                    }
                    ControlField::S { kind, .. } => {
                        let out = s.on_s_frame(ctx, &frame);
                        // RNR/RR with P=1 could trigger timer recovery in the future.
                        _ = kind;
                        (Link::Connected(s), out)
                    }
                    ControlField::U {
                        kind: UnnumberedKind::Disc,
                        ..
                    } => {
                        let (next, out) = s.on_disc(ctx, &frame);
                        (Link::Disconnected(next), out)
                    }
                    ControlField::U {
                        kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme,
                        ..
                    } => {
                        let (next, out) = s.on_sabm_while_connected(ctx, &frame);
                        (Link::Connected(next), out)
                    }
                    ControlField::U {
                        kind: UnnumberedKind::Xid,
                        ..
                    } => {
                        let out = s.on_xid_response(ctx, &frame);
                        (Link::Connected(s), out)
                    }
                    ControlField::U {
                        kind: UnnumberedKind::Frmr,
                        ..
                    } => {
                        let out = s.on_frmr(ctx);
                        (Link::Connected(s), out)
                    }
                    _ => (Link::Connected(s), smallvec![]),
                }
            }
            (Link::Connected(mut s), Event::DataRequest(data)) => {
                match s.on_data_request(ctx, data) {
                    Ok(out) => (Link::Connected(s), out),
                    Err(data) => (
                        Link::Connected(s),
                        smallvec![Output::Indication(Indication::DataRequestRejected { data })],
                    ),
                }
            }
            (Link::Connected(s), Event::DisconnectRequest) => {
                let (next, out) = s.on_disconnect_request(ctx);
                (Link::AwaitingRelease(next), out)
            }
            (Link::Connected(s), Event::T1Expired) => {
                let tr = TimerRecovery { inner: s };
                handle_timer_recovery_t1(tr, ctx)
            }
            (Link::Connected(mut s), Event::T2Expired) => {
                let out = s.on_t2_expired(ctx);
                (Link::Connected(s), out)
            }
            (Link::Connected(s), Event::T3Expired) => {
                let (tr, out) = s.on_t3_expired(ctx);
                (Link::TimerRecovery(tr), out)
            }

            // --- TimerRecovery ---
            (Link::TimerRecovery(mut tr), Event::FrameReceived(frame)) => {
                match frame.control {
                    ControlField::I { .. } => {
                        let out = tr.on_i_frame(ctx, &frame);
                        (Link::TimerRecovery(tr), out)
                    }
                    ControlField::S {
                        poll_final: true, ..
                    } => {
                        // F=1 response — recovery complete.
                        let (connected, out) = tr.on_final_response(ctx, &frame);
                        (Link::Connected(connected), out)
                    }
                    ControlField::S { .. } => {
                        // S-frame without F=1 during recovery — process ack.
                        let out = tr.inner.on_s_frame(ctx, &frame);
                        (Link::TimerRecovery(tr), out)
                    }
                    ControlField::U {
                        kind: UnnumberedKind::Disc,
                        ..
                    } => {
                        let (next, out) = tr.inner.on_disc(ctx, &frame);
                        (Link::Disconnected(next), out)
                    }
                    _ => (Link::TimerRecovery(tr), smallvec![]),
                }
            }
            (Link::TimerRecovery(tr), Event::T1Expired) => handle_timer_recovery_t1(tr, ctx),

            // --- Catch-all: event not applicable to current state ---
            (state, _) => (state, smallvec![]),
        }
    }
}

fn handle_timer_recovery_t1(tr: TimerRecovery, ctx: &LinkContext) -> (Link, SmallVec<[Output; 4]>) {
    match tr.on_t1_expired(ctx) {
        TimerRecoveryT1Result::Retry(next, out) => (Link::TimerRecovery(next), out),
        TimerRecoveryT1Result::GiveUp(next, out) => (Link::Disconnected(next), out),
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::{Indication, NegotiatedParams, TimerControl, TimerId};
    use super::super::{Final, Poll, UnnumberedKind};
    use super::*;
    use crate::station;

    fn test_ctx() -> LinkContext {
        LinkContext {
            local_id: station::Id::try_from("NJ7P").unwrap(),
            remote_id: station::Id::try_from("N7LEM").unwrap(),
            params: NegotiatedParams::v2_0_defaults(),
        }
    }

    fn ua_response() -> Frame {
        Frame::response_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Ua,
            Final::Final,
        )
    }

    fn disc_command() -> Frame {
        Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Disc,
            Poll::Poll,
        )
    }

    /// Full connection lifecycle: connect → data → disconnect.
    #[test]
    fn lifecycle_connect_send_disconnect() {
        let mut ctx = test_ctx();

        // 1. Start disconnected.
        let link = Link::Disconnected(Disconnected);

        // 2. Connect request → AwaitingConnection, SABME sent.
        let (link, outputs) = link.handle(&mut ctx, Event::ConnectRequest);
        assert!(matches!(link, Link::AwaitingConnection(_)));
        assert!(outputs.iter().any(|o| matches!(o, Output::Transmit(_))));
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, Output::Timer(TimerControl::Start(TimerId::T1, _))))
        );

        // 3. UA received → Connected (v2.2: XID pending, ConnectConfirm deferred).
        let (link, outputs) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
        assert!(matches!(link, Link::Connected(_)));
        // XID command sent, ConnectConfirm NOT yet emitted.
        assert!(outputs.iter().any(|o| matches!(o, Output::Transmit(_))));
        assert!(!outputs.contains(&Output::Indication(Indication::ConnectConfirm)));

        // 3b. XID response → ConnectConfirm now emitted.
        let xid_params = crate::ax25::xid::XidParams::from_params(&ctx.params);
        let mut xid_resp = Frame::response_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Xid,
            Final::Final,
        );
        xid_resp.info = Bytes::from(xid_params.encode());
        let (link, outputs) = link.handle(&mut ctx, Event::FrameReceived(xid_resp));
        assert!(matches!(link, Link::Connected(_)));
        assert!(outputs.contains(&Output::Indication(Indication::ConnectConfirm)));

        // 4. Send data → I-frame transmitted.
        let (link, outputs) =
            link.handle(&mut ctx, Event::DataRequest(Bytes::from_static(b"hello")));
        assert!(matches!(link, Link::Connected(_)));
        assert!(outputs.iter().any(|o| matches!(o, Output::Transmit(_))));

        // 5. DISC received → Disconnected, UA sent.
        let (link, outputs) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        assert!(
            outputs
                .iter()
                .any(|o| { matches!(o, Output::Indication(Indication::Disconnect { .. })) })
        );

        // Verify final state.
        assert!(matches!(link, Link::Disconnected(_)));
    }
}
