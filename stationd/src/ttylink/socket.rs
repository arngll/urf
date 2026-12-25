// SPDX-License-Identifier: ISC

use std::path::Path;
use std::pin::Pin;

use bytes::Bytes;
use futures_util::Stream;
use station_api::v1;
use station_api::v1::attach_request::Said;
use station_api::v1::tty_link_server::{TtyLink, TtyLinkServer};
use tokio::net::UnixListener;
use tonic::{Request, Response, Status, Streaming};

use super::{Call, Port};
use internet_utils::session::internet_terminal;
use internet_utils::ttylink::Party;
use urf::circuit::{Circuit, Reader, Sender, pair};
use urf::listen::Bound;
use urf::packet::wire::Malformed;
use urf::service::well_formed;
use urf::types::circuit::{Received, Terminal};

const CIRCUIT_QUEUE: usize = 32;

pub(crate) fn serve(path: &Path, port: Port) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = Bound::Unix(UnixListener::bind(path)?, path.to_owned());
    let router = tonic::transport::Server::builder().add_service(TtyLinkServer::new(port));
    tokio::spawn(async move {
        if let Err(e) = router.serve_with_incoming(listener.incoming()).await {
            log::error!("TTY-Link's socket: {e}");
        }
    });
    Ok(())
}

fn who(first: Option<v1::AttachRequest>) -> Result<Party, Malformed> {
    match first.and_then(|first| first.said) {
        Some(Said::Party(party)) => party.try_into(),
        Some(Said::Data(_) | Said::LocalEcho(_)) | None => Err(Malformed::absent("party")),
    }
}

impl Port {
    async fn attached(&self, party: Party, circuit: Circuit) {
        match party {
            Party::Operator(operator) => {
                log::info!("TTY-Link operator {operator}");
                if let Some(operator) = self.open(circuit).await {
                    tokio::spawn(operator.operate());
                }
            }
            Party::Caller { id, protocol, local_echo } => {
                log::info!("TTY-Link: {id} by {protocol}");
                let (port, call) = (self.clone(), Call { caller: id, protocol });
                let terminal = internet_terminal(local_echo);
                tokio::spawn(async move { port.answer(call, terminal, circuit).await });
            }
        }
    }
}

#[tonic::async_trait]
impl TtyLink for Port {
    type AttachStream = Pin<Box<dyn Stream<Item = Result<v1::AttachReply, Status>> + Send>>;

    async fn attach(
        &self,
        request: Request<Streaming<v1::AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let mut requests = request.into_inner();
        let party = well_formed(who(requests.message().await?))?;
        let (ours, theirs) = pair(CIRCUIT_QUEUE);
        self.attached(party, theirs).await;
        let (sender, reader) = ours.split();
        tokio::spawn(typed(requests, sender));
        Ok(Response::new(Box::pin(futures_util::stream::unfold(reader, shown))))
    }
}

async fn typed(mut requests: Streaming<v1::AttachRequest>, sender: Sender) {
    while let Ok(Some(request)) = requests.message().await {
        let taken = match request.said {
            Some(Said::Data(data)) => sender.send(Bytes::from(data)).await,
            Some(Said::LocalEcho(local)) => sender.set_terminal(Terminal::LocalEcho(local)).await,
            Some(Said::Party(_)) | None => Ok(()),
        };
        if taken.is_err() {
            break;
        }
    }
    sender.disconnect();
}

async fn shown(
    mut reader: Box<dyn Reader>,
) -> Option<(Result<v1::AttachReply, Status>, Box<dyn Reader>)> {
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                return Some((Ok(v1::AttachReply { data: data.into() }), reader));
            }
            Ok(Received::Terminal(_) | Received::Reset(_) | Received::Lost(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests;
