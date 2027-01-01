// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use packet_api::v1::ErrorReason;
use tonic::Status;
use urf::ax25::codec::xid::{Named, Order};
use urf::ax25::codec::{Frame, Unnumbered};
use urf::ax25::wire::{Queried, Query, Refusal, SendRaw, Test, Tested, XidAnswer};
use urf::packet::link::Mode;
use urf::packet::status;
use urf_protocol::ax25::{ControlField, Poll, UnnumberedKind};

use super::{Service, stopping};
use crate::answers::{Answer, Awaiting, Question};
use crate::api::Number;
use crate::port;
use crate::switch::{LinkKey, NotAsked};

impl Service {
    pub(super) async fn test(&self, client: Number, test: Test) -> Result<Tested, Status> {
        let Test { port, source, destination, via, info, mode } = test;
        let command = Frame::command_u(destination, source, Unnumbered::Test, Poll::Poll)
            .with_info(info)
            .with_digipeaters(&via);
        let send = SendRaw { port, frame: command.clone().into(), mode };
        let port = self.sent_from_its_source(client, &send, ("", "info"))?;
        let key = LinkKey { port, remote: destination, local: source };
        let awaiting = self.0.switch.answers().expect(key, Question::Test);
        let mut awaiting = awaiting.ok_or(NotAsked::Waiting).map_err(not_asked)?;
        let answered = self.answer_to((port, &command, mode), &mut awaiting).await;
        let (answer, elapsed) = answered.ok_or_else(stopping)?;
        let info = answer.frame.info().clone();
        Ok(Tested { info, reception: answer.reception, elapsed })
    }

    pub(super) async fn query(&self, client: Number, query: Query) -> Result<Queried, Status> {
        let Query { port, source, destination, via, mode } = query;
        let asks = Frame::command_u(destination, source, Unnumbered::Xid, Poll::Poll)
            .with_digipeaters(&via);
        let send = SendRaw { port, frame: asks.into(), mode };
        let port = self.sent_from_its_source(client, &send, ("", "info"))?;
        let key = LinkKey { port, remote: destination, local: source };
        let switch = &self.0.switch;
        let mut awaiting = switch.expect_xid(key).map_err(not_asked)?;
        let mut asks_in = async |order| {
            let command = switch.xid_command(&key, &via, mode, order);
            let answered = self.answer_to((port, &command, mode), &mut awaiting).await;
            answered.ok_or_else(|| not_asked(NotAsked::Linked))
        };
        let (mut answer, mut elapsed) = asks_in(Order::Figure).await?;
        if said(&answer.frame) == XidAnswer::Refused(Refusal::FrameReject) {
            (answer, elapsed) = asks_in(Order::Reversed).await?;
        }
        Ok(Queried { answer: said(&answer.frame), reception: answer.reception, elapsed })
    }

    async fn answer_to(
        &self,
        (port, command, mode): (port::Num, &Frame, Option<Mode>),
        awaiting: &mut Awaiting<'_>,
    ) -> Option<(Answer, Duration)> {
        let asked = Instant::now();
        self.0.switch.transmit_on_port(port, command, mode);
        let answer = awaiting.answer().await?;
        let elapsed = answer.at.saturating_duration_since(asked);
        Some((answer, elapsed))
    }
}

fn said(frame: &Frame) -> XidAnswer {
    match frame.control() {
        ControlField::U { kind: UnnumberedKind::Dm, .. } => {
            XidAnswer::Refused(Refusal::DisconnectedMode)
        }
        ControlField::U { kind: UnnumberedKind::Frmr, .. } => {
            XidAnswer::Refused(Refusal::FrameReject)
        }
        _ => match Named::parse(frame.info()) {
            Ok(named) => XidAnswer::Named(named.into()),
            Err(_) => XidAnswer::Unreadable(frame.info().clone()),
        },
    }
}

fn not_asked(why: NotAsked) -> Status {
    match why {
        NotAsked::Waiting => {
            status::refused(ErrorReason::InUse, "an answer from that station is already waited for")
        }
        NotAsked::Linked => status::refused(
            ErrorReason::NotLive,
            "there is a link with that station, or a call that is making one",
        ),
    }
}
