// SPDX-License-Identifier: ISC

use std::time::Instant;

use packet_api::v1::ErrorReason;
use tonic::Status;
use urf::ax25;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::packet::status;
use urf_protocol::ax25::Poll;

use super::{Service, stopping};
use crate::answers::Question;
use crate::api::Number;
use crate::switch::LinkKey;

impl Service {
    pub(super) async fn test(
        &self,
        client: Number,
        test: ax25::wire::Test,
    ) -> Result<ax25::wire::Tested, Status> {
        let ax25::wire::Test { port, source, destination, via, info, mode } = test;
        let command = Frame::command_u(destination, source, Unnumbered::Test, Poll::Poll)
            .with_info(info)
            .with_digipeaters(&via);
        let send = ax25::wire::SendRaw { port, frame: command.clone().into(), mode };
        let port = self.sent_from_its_source(client, &send, ("", "info"))?;
        let key = LinkKey { port, remote: destination, local: source };
        let answers = self.0.switch.answers();
        let mut awaiting = answers.expect(key, Question::Test).ok_or_else(already_asked)?;
        let asked = Instant::now();
        self.0.switch.transmit_on_port(port, &command, mode);
        let answer = awaiting.answer().await.ok_or_else(stopping)?;
        Ok(ax25::wire::Tested {
            info: answer.frame.info().clone(),
            reception: answer.reception,
            elapsed: answer.at.saturating_duration_since(asked),
        })
    }
}

fn already_asked() -> Status {
    status::refused(ErrorReason::InUse, "an answer from that station is already waited for")
}
