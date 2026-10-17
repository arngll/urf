// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::sync::{Notify, mpsc};
use urf::transport::Established;

use super::*;

fn slow(release: Arc<Notify>) -> urf::packetd::Protocol {
    urf::packetd::Protocol::double(urf::packetd::Scripted {
        dial: Some(Box::new(move |_| {
            let release = release.clone();
            Box::pin(async move {
                release.notified().await;
                Ok(Established {
                    id: urf::transport::CircuitId(1),
                    protocol: urf::transport::Protocol::Netrom,
                    port: None,
                    circuit: urf::circuit::pair(4).0,
                })
            })
        })),
        ..urf::packetd::Scripted::default()
    })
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
    tokio::spawn(converse(heard, answers, Arc::new(slow(release.clone())), node));

    requests.send(r#"{"type":"open","id":1,"remote":"W1AW"}"#.to_owned()).await.unwrap();
    requests.send(r#"{"type":"keepalive"}"#.to_owned()).await.unwrap();
    assert_eq!(next(&mut responses).await, RhpResponse::KeepaliveReply);

    release.notify_one();
    assert_eq!(next(&mut responses).await, RhpResponse::open_ok(1, 1));
}
