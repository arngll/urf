// SPDX-License-Identifier: ISC

use std::pin::Pin;

use bstr::BString;
use futures_util::{Stream, StreamExt};
use tokio::sync::mpsc;
use tonic::{Request, Response, Status};
use urf::service::well_formed;
use user_api::v1;
use user_api::v1::drain_event::Event as DrainEvent;
use user_api::v1::session_event::Event;

use crate::table::{Draining, Refused, Seat, Table, Token};
use userd_client::sessions::{Lines, Number, Opening, Placed};
use userd_client::wire::read_callsign;

pub(crate) struct Sessions {
    pub(crate) table: Table,
}

impl From<Refused> for Status {
    fn from(refused: Refused) -> Self {
        let why = refused.to_string();
        match refused {
            Refused::NoSession(_) => Status::not_found(why),
            Refused::Taken(_) => Status::already_exists(why),
            Refused::NoTerminal
            | Refused::Transferring
            | Refused::HeldElsewhere
            | Refused::ShuttingDown => Status::failed_precondition(why),
            Refused::Behind => Status::resource_exhausted(why),
            Refused::Gone => Status::unavailable(why),
            Refused::NotRecorded(_) | Refused::Stopped => Status::internal(why),
        }
    }
}

fn number(number: u64) -> Result<Number, Status> {
    Number::new(number).ok_or_else(|| Status::invalid_argument("the request names no session"))
}

fn event(event: Event) -> v1::SessionEvent {
    v1::SessionEvent { event: Some(event) }
}

async fn told(mut seat: Seat) -> Option<(v1::SessionEvent, Seat)> {
    let text = seat.told().await?;
    Some((event(Event::Told(v1::Told { text: text.into() })), seat))
}

async fn heard(
    mut lines: mpsc::Receiver<BString>,
) -> Option<(v1::SessionEvent, mpsc::Receiver<BString>)> {
    let text = lines.recv().await?;
    Some((event(Event::Told(v1::Told { text: text.into() })), lines))
}

type Streamed<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;
type Events = Streamed<v1::SessionEvent>;

fn drain_event(event: DrainEvent) -> v1::DrainEvent {
    v1::DrainEvent { event: Some(event) }
}

#[tonic::async_trait]
impl v1::sessions_server::Sessions for Sessions {
    type OpenStream = Events;
    type HearStream = Events;
    type DrainStream = Streamed<v1::DrainEvent>;

    async fn open(
        &self,
        request: Request<v1::OpenRequest>,
    ) -> Result<Response<Self::OpenStream>, Status> {
        let opening = Opening::try_from(request.into_inner())
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        let seat = self.table.enter(opening).await?;
        let opened = event(Event::Opened(v1::Opened { number: seat.number().get() }));
        let events = futures_util::stream::once(std::future::ready(opened))
            .chain(futures_util::stream::unfold(seat, told));
        Ok(Response::new(Box::pin(events.map(Ok))))
    }

    async fn hang_up(
        &self,
        request: Request<v1::HangUpRequest>,
    ) -> Result<Response<v1::HangUpReply>, Status> {
        self.table.hang_up(number(request.into_inner().number)?).await?;
        Ok(Response::new(v1::HangUpReply {}))
    }

    async fn list(&self, _: Request<v1::ListRequest>) -> Result<Response<v1::ListReply>, Status> {
        let sessions = self.table.list().await?.iter().map(v1::Session::from).collect();
        Ok(Response::new(v1::ListReply { sessions }))
    }

    async fn started(
        &self,
        request: Request<v1::StartedRequest>,
    ) -> Result<Response<v1::StartedReply>, Status> {
        let request = request.into_inner();
        self.table.started(number(request.number)?, request.pid).await?;
        Ok(Response::new(v1::StartedReply {}))
    }

    async fn doing(
        &self,
        request: Request<v1::DoingRequest>,
    ) -> Result<Response<v1::DoingReply>, Status> {
        let request = request.into_inner();
        let lines = if request.refuses_lines { Lines::Refused } else { Lines::Shown };
        self.table.doing(number(request.number)?, request.doing, lines).await?;
        Ok(Response::new(v1::DoingReply {}))
    }

    async fn tell(
        &self,
        request: Request<v1::TellRequest>,
    ) -> Result<Response<v1::TellReply>, Status> {
        let request = request.into_inner();
        self.table.tell(number(request.number)?, request.text.into()).await?;
        Ok(Response::new(v1::TellReply {}))
    }

    async fn hear(
        &self,
        request: Request<v1::HearRequest>,
    ) -> Result<Response<Self::HearStream>, Status> {
        let lines = self.table.hear(number(request.into_inner().number)?).await?;
        let events = futures_util::stream::unfold(lines, heard);
        Ok(Response::new(Box::pin(events.map(Ok))))
    }

    async fn call_placed(
        &self,
        request: Request<v1::CallPlacedRequest>,
    ) -> Result<Response<v1::CallPlacedReply>, Status> {
        let request = request.into_inner();
        let number = number(request.number)?;
        let placed = request
            .placed
            .ok_or_else(|| Status::invalid_argument("the request names no call"))
            .and_then(|placed| {
                Placed::try_from(placed).map_err(|e| Status::invalid_argument(e.to_string()))
            })?;
        let Token(call) = self.table.placed(number, placed).await?;
        Ok(Response::new(v1::CallPlacedReply { call }))
    }

    async fn call_ended(
        &self,
        request: Request<v1::CallEndedRequest>,
    ) -> Result<Response<v1::CallEndedReply>, Status> {
        let request = request.into_inner();
        self.table.call_ended(number(request.number)?, Token(request.call)).await?;
        Ok(Response::new(v1::CallEndedReply {}))
    }

    async fn tell_all(
        &self,
        request: Request<v1::TellAllRequest>,
    ) -> Result<Response<v1::TellAllReply>, Status> {
        let told = self.table.tell_all(request.into_inner().text.into()).await?;
        Ok(Response::new(v1::TellAllReply { told: told as u64 }))
    }

    async fn tell_user(
        &self,
        request: Request<v1::TellUserRequest>,
    ) -> Result<Response<v1::TellUserReply>, Status> {
        let v1::TellUserRequest { callsign, text } = request.into_inner();
        let user = well_formed(read_callsign("callsign", &callsign))?;
        let told = self.table.tell_user(user, text.into()).await?;
        Ok(Response::new(v1::TellUserReply { told: told as u64 }))
    }

    async fn drain(
        &self,
        _: Request<v1::DrainRequest>,
    ) -> Result<Response<Self::DrainStream>, Status> {
        let Draining { sessions, drained } = self.table.drain().await?;
        let begun = drain_event(DrainEvent::Draining(v1::Draining { sessions: sessions as u64 }));
        let ended = async move {
            drained.await.map_err(|_| Status::from(Refused::Stopped))?;
            Ok(drain_event(DrainEvent::Drained(v1::Drained {})))
        };
        let events = futures_util::stream::once(std::future::ready(Ok(begun)))
            .chain(futures_util::stream::once(ended));
        Ok(Response::new(Box::pin(events)))
    }
}

#[cfg(test)]
mod tests;
