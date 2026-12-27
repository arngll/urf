// SPDX-License-Identifier: ISC

use messages_api::v1;
use urf::station;
use urf_mail::message::{self, Area};

use super::{Handle, Requester};
use crate::{Error, wire};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaCounts {
    pub area: Area,
    pub count: usize,
    pub new: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AreaListing {
    pub next_number: message::Number,
    pub entries: Vec<message::Entry>,
}

impl Handle {
    pub async fn make_area(&self, area: &Area, requester: Requester) -> Result<(), Error> {
        let request = v1::MakeAreaRequest {
            area: area.path().into(),
            requester: Some(wire::requester(requester)),
        };
        self.messages
            .ask(|mut client| async move { client.make_area(request).await })
            .await
            .map(drop)
    }

    pub async fn remove_area(&self, area: &Area, requester: Requester) -> Result<(), Error> {
        let request = v1::RemoveAreaRequest {
            area: area.path().into(),
            requester: Some(wire::requester(requester)),
        };
        self.messages
            .ask(|mut client| async move { client.remove_area(request).await })
            .await
            .map(drop)
    }

    pub async fn made_areas(
        &self,
        user: &station::Callsign,
        requester: Requester,
    ) -> Result<Vec<AreaCounts>, Error> {
        let request = v1::ListMadeAreasRequest {
            callsign: user.to_string(),
            requester: Some(wire::requester(requester)),
        };
        let reply = self
            .messages
            .ask(|mut client| async move { client.list_made_areas(request).await })
            .await?;
        wire::replied(reply.areas.iter().map(wire::filing::read_area_counts).collect())
    }

    pub async fn list_area(&self, area: &Area, requester: Requester) -> Result<AreaListing, Error> {
        let request = v1::ListAreaRequest {
            area: area.path().into(),
            requester: Some(wire::requester(requester)),
        };
        let reply =
            self.messages.ask(|mut client| async move { client.list_area(request).await }).await?;
        wire::replied(wire::filing::read_area_listing(reply))
    }

    pub async fn file(
        &self,
        names: &[message::Name],
        into: &Area,
        requester: Requester,
    ) -> Result<Vec<message::Name>, Error> {
        let request = v1::FileRequest {
            places: names.iter().map(wire::place).collect(),
            into: into.path().into(),
            requester: Some(wire::requester(requester)),
        };
        let reply =
            self.messages.ask(|mut client| async move { client.file(request).await }).await?;
        wire::replied(wire::filing::read_places(&reply.places))
    }

    pub async fn move_to(
        &self,
        names: &[message::Name],
        into: &Area,
        requester: Requester,
    ) -> Result<Vec<message::Name>, Error> {
        let request = v1::MoveRequest {
            places: names.iter().map(wire::place).collect(),
            into: into.path().into(),
            requester: Some(wire::requester(requester)),
        };
        let reply =
            self.messages.ask(|mut client| async move { client.r#move(request).await }).await?;
        wire::replied(wire::filing::read_places(&reply.places))
    }

    pub async fn unfile(&self, names: &[message::Name], requester: Requester) -> Result<(), Error> {
        let request = v1::UnfileRequest {
            places: names.iter().map(wire::place).collect(),
            requester: Some(wire::requester(requester)),
        };
        self.messages.ask(|mut client| async move { client.unfile(request).await }).await.map(drop)
    }

    pub async fn discard(
        &self,
        area: &Area,
        ids: &[message::Id],
        requester: Requester,
    ) -> Result<(), Error> {
        let request = v1::DiscardRequest {
            area: area.path().into(),
            ids: wire::ids(ids),
            requester: Some(wire::requester(requester)),
        };
        self.messages.ask(|mut client| async move { client.discard(request).await }).await.map(drop)
    }
}
