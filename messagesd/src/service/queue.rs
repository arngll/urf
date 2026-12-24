// SPDX-License-Identifier: ISC

use messages_api::v1;
use messages_api::v1::queue_list_request::Which;
use messagesd_client::wire;
use tonic::{Request, Response, Status};
use urf::store::StoreError;
use urf::types::{message, station};
use urf::wire::{Malformed, moment};

use super::{asked, well_formed};
use crate::store::message::Handle;

pub(super) struct Queue {
    pub(super) store: Handle,
}

enum Waiting {
    Queued,
    Unrouted,
    For(station::Id),
    Email(Option<message::At>),
}

impl Waiting {
    fn read(which: Option<Which>) -> Result<Self, Malformed> {
        Ok(match which.ok_or_else(|| Malformed::absent("which"))? {
            Which::Queued(v1::Queued {}) => Self::Queued,
            Which::Unrouted(v1::Unrouted {}) => Self::Unrouted,
            Which::PendingFor(partner) => Self::For(wire::read_partner("pending_for", &partner)?),
            Which::UnforwardedEmail(v1::UnforwardedEmail { relay }) => Self::Email(
                relay.map(|at| wire::read_at("unforwarded_email.relay", &at)).transpose()?,
            ),
        })
    }

    fn list(&self, store: &Handle) -> Result<Vec<message::Id>, StoreError> {
        match self {
            Self::Queued => {
                let mut queued: Vec<_> = store.queued()?.into_iter().collect();
                queued.sort_unstable();
                Ok(queued)
            }
            Self::Unrouted => store.unrouted(),
            Self::For(partner) => store.pending_for_remote(partner),
            Self::Email(relay) => store.unforwarded_email(relay.as_ref()),
        }
    }
}

#[tonic::async_trait]
impl v1::queue_server::Queue for Queue {
    async fn list(
        &self,
        request: Request<v1::QueueListRequest>,
    ) -> Result<Response<v1::QueueListReply>, Status> {
        let waiting = well_formed(Waiting::read(request.into_inner().which))?;
        let ids = asked(&self.store, move |store| waiting.list(store)).await?;
        Ok(Response::new(v1::QueueListReply { ids: wire::ids(&ids) }))
    }

    async fn enqueue(
        &self,
        request: Request<v1::EnqueueRequest>,
    ) -> Result<Response<v1::EnqueueReply>, Status> {
        let v1::EnqueueRequest { id, partners, now, routed } = request.into_inner();
        let id = message::Id(id);
        let partners = well_formed(wire::read_partners("partners", &partners))?;
        let now = well_formed(moment("now", now))?;
        asked(&self.store, move |store| {
            if routed {
                store.enqueue_and_mark_routed(id, partners, now)
            } else {
                store.enqueue_for_remotes(id, partners, now)
            }
        })
        .await?;
        Ok(Response::new(v1::EnqueueReply {}))
    }

    async fn confirm_sent(
        &self,
        request: Request<v1::ConfirmSentRequest>,
    ) -> Result<Response<v1::ConfirmSentReply>, Status> {
        let v1::ConfirmSentRequest { id, partner, now } = request.into_inner();
        let partner = well_formed(wire::read_partner("partner", &partner))?;
        let now = well_formed(moment("now", now))?;
        asked(&self.store, move |store| store.confirm_sent(message::Id(id), &partner, now)).await?;
        Ok(Response::new(v1::ConfirmSentReply {}))
    }

    async fn unroute_unsent(
        &self,
        _: Request<v1::UnrouteUnsentRequest>,
    ) -> Result<Response<v1::UnrouteUnsentReply>, Status> {
        let ids = asked(&self.store, Handle::unroute_unsent).await?;
        Ok(Response::new(v1::UnrouteUnsentReply { ids: wire::ids(&ids) }))
    }
}
