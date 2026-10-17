// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, mpsc};
use urf::session::Established;
use urf::transport::Endpoint;
use urf::transport::Protocol;

use super::*;

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn caller(text: &str, may_transmit: bool) -> Caller {
    Caller {
        id: id(text),
        protocol: Protocol::Http,
        authenticated: true,
        may_transmit,
        remote: None,
        port: None,
    }
}

fn calls(packetd: urf::packetd::Protocol) -> Calls {
    Calls::new(Some(Arc::new(packetd)), BTreeSet::from([id("N7LEM"), id("N7LEM-1")]))
}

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

struct Conversation {
    requests: mpsc::Sender<String>,
    responses: mpsc::Receiver<RhpResponse>,
}

fn conversation(calls: Calls, caller: Caller) -> Conversation {
    let (requests, heard) = mpsc::channel(4);
    let (answers, responses) = mpsc::channel(4);
    tokio::spawn(converse(heard, answers, calls, caller));
    Conversation { requests, responses }
}

impl Conversation {
    async fn ask(&self, text: &str) {
        self.requests.send(text.to_owned()).await.unwrap();
    }

    async fn next(&mut self) -> RhpResponse {
        tokio::time::timeout(Duration::from_secs(5), self.responses.recv())
            .await
            .expect("an answer")
            .expect("the connection is open")
    }
}

#[tokio::test]
async fn a_call_still_connecting_holds_up_nothing_else_on_the_connection() {
    let release = Arc::new(Notify::new());
    let mut rhp = conversation(calls(slow(release.clone())), caller("KZ2X-7", true));

    rhp.ask(r#"{"type":"open","id":1,"remote":"W1AW"}"#).await;
    rhp.ask(r#"{"type":"keepalive"}"#).await;
    assert_eq!(rhp.next().await, RhpResponse::KeepaliveReply);

    release.notify_one();
    assert_eq!(rhp.next().await, RhpResponse::open_ok(1, 1));
}

#[tokio::test]
async fn a_call_goes_out_from_the_callers_flipped_ssid_and_what_comes_back_is_numbered_until_it_ends()
 {
    let (placed, mut answered) = mpsc::channel(1);
    let packetd = urf::test_util::Double::answering(placed).protocol();
    let mut rhp = conversation(calls(packetd), caller("KZ2X-7", true));

    rhp.ask(r#"{"type":"open","id":1,"remote":"W1AW"}"#).await;
    assert_eq!(rhp.next().await, RhpResponse::open_ok(1, 1));
    let (endpoint, far) = answered.recv().await.expect("the call reaches packetd");
    assert_eq!(endpoint, Endpoint::Netrom { dst: id("W1AW"), user: id("KZ2X-8") });
    assert_eq!(
        rhp.next().await,
        RhpResponse::Status { seqno: 1, handle: 1, flags: StatusFlags::CONNECTED }
    );

    far.send(bytes::Bytes::from_static(b"hi\r")).await.unwrap();
    assert_eq!(
        rhp.next().await,
        RhpResponse::Recv { seqno: 2, handle: 1, data: "hi\r".to_owned() }
    );

    far.disconnect();
    assert_eq!(rhp.next().await, RhpResponse::Close { seqno: 3, handle: 1 });
}

#[tokio::test]
async fn a_local_not_the_callers_a_source_that_is_the_stations_own_and_an_unproved_caller_are_refused()
 {
    let (placed, mut answered) = mpsc::channel(1);
    let packetd = urf::test_util::Double::answering(placed).protocol();
    let mut rhp = conversation(calls(packetd), caller("KZ2X-7", true));

    rhp.ask(r#"{"type":"open","id":1,"remote":"W1AW","local":"N7LEM"}"#).await;
    assert_eq!(
        rhp.next().await,
        RhpResponse::open_err(1, ErrCode::BadParameter, "N7LEM is not KZ2X")
    );
    rhp.ask(r#"{"type":"open","id":2,"remote":"W1AW","local":"KZ2X-3"}"#).await;
    let (endpoint, _far) = answered.recv().await.expect("the caller's own SSID is placed");
    assert_eq!(endpoint, Endpoint::Netrom { dst: id("W1AW"), user: id("KZ2X-12") });
    assert_eq!(rhp.next().await, RhpResponse::open_ok(2, 1));

    let (placed, mut answered) = mpsc::channel(1);
    let packetd = urf::test_util::Double::answering(placed).protocol();
    let mut own = conversation(calls(packetd), caller("N7LEM-14", true));
    own.ask(r#"{"type":"open","id":3,"remote":"W1AW"}"#).await;
    assert_eq!(
        own.next().await,
        RhpResponse::open_err(3, ErrCode::BadParameter, "N7LEM-1 is the station's own callsign")
    );

    let (placed, _) = mpsc::channel(1);
    let packetd = urf::test_util::Double::answering(placed).protocol();
    let mut unproved = conversation(calls(packetd), caller("KZ2X", false));
    unproved.ask(r#"{"type":"open","id":4,"remote":"W1AW"}"#).await;
    assert_eq!(
        unproved.next().await,
        RhpResponse::open_err(4, ErrCode::NoResource, "KZ2X has not proved they may transmit")
    );
    assert!(answered.try_recv().is_err(), "packetd never hears of a refused call");
}
