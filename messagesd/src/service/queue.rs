// SPDX-License-Identifier: ISC

use messages_api::v1;
use messagesd_client::wire;
use tonic::{Request, Response, Status};

use super::{asked, well_formed};
use crate::store::message::Handle;

pub(super) struct Queue {
    pub(super) store: Handle,
}

#[tonic::async_trait]
impl v1::queue_server::Queue for Queue {
    async fn list(
        &self,
        request: Request<v1::QueueListRequest>,
    ) -> Result<Response<v1::QueueListReply>, Status> {
        let pending_for = request.into_inner().pending_for;
        let partner = well_formed(wire::read_partner("pending_for", &pending_for))?;
        let ids = asked(&self.store, move |store| store.pending_for_remote(&partner)).await?;
        Ok(Response::new(v1::QueueListReply { ids: wire::ids(&ids) }))
    }
}
