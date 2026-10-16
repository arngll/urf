// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{Notify, mpsc};
use urf::transport::{EngineError, Established, Port, Status};
use urf::types::netrom::routing;

use super::*;

struct Slow(Arc<Notify>);

#[async_trait::async_trait]
impl Connector for Slow {
    async fn connect(&self, _: urf::transport::Endpoint) -> Result<Established, EngineError> {
        self.0.notified().await;
        Ok(Established {
            id: urf::transport::CircuitId(1),
            protocol: urf::transport::Protocol::Netrom,
            port: None,
            circuit: urf::circuit::pair(4).0,
        })
    }

    async fn send_ui(
        &self,
        _: &port::Name,
        _: station::Id,
        _: station::Id,
        _: &[station::Id],
        _: Bytes,
    ) -> Result<(), EngineError> {
        Err(EngineError::NoBackend)
    }

    fn ports(&self) -> BTreeMap<port::Num, Port> {
        BTreeMap::new()
    }

    async fn routes(&self) -> Result<routing::Tables, EngineError> {
        Err(EngineError::NoBackend)
    }

    async fn status(&self) -> Result<Status, EngineError> {
        Err(EngineError::NoBackend)
    }

    fn listen(&self, _: Arc<dyn urf::transport::Router>) {}
}

async fn next(responses: &mut mpsc::Receiver<RhpResponse>) -> RhpResponse {
    tokio::time::timeout(Duration::from_secs(5), responses.recv())
        .await
        .expect("an answer")
        .expect("the connection is open")
}

#[tokio::test]
async fn a_call_still_connecting_holds_up_nothing_else_on_the_connection() {
    let release = Arc::new(Notify::new());
    let (requests, heard) = mpsc::channel(4);
    let (answers, mut responses) = mpsc::channel(4);
    let node = station::Id::parse("N7LEM").unwrap();
    tokio::spawn(converse(heard, answers, Arc::new(Slow(release.clone())), node));

    requests.send(r#"{"type":"open","id":1,"remote":"W1AW"}"#.to_owned()).await.unwrap();
    requests.send(r#"{"type":"keepalive"}"#.to_owned()).await.unwrap();
    assert_eq!(next(&mut responses).await, RhpResponse::KeepaliveReply);

    release.notify_one();
    assert_eq!(next(&mut responses).await, RhpResponse::open_ok(1, 1));
}
