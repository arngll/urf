// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use packet_api::v1::station_client::StationClient;
use tonic::transport::Channel;
use tonic_types::StatusExt;

use crate::sessions::Service;

type Started = tokio::sync::mpsc::UnboundedReceiver<(Duration, tokio::sync::oneshot::Sender<()>)>;

struct Manual(tokio::sync::mpsc::UnboundedSender<(Duration, tokio::sync::oneshot::Sender<()>)>);

impl crate::acks::Timer for Manual {
    fn elapse(
        &self,
        after: Duration,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        let (fire, fired) = tokio::sync::oneshot::channel();
        let _ = self.0.send((after, fire));
        Box::pin(async move {
            let _ = fired.await;
        })
    }
}

struct Served {
    address: String,
    graces: Started,
}

async fn served() -> Served {
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    let switch = crate::switch::Handle::new(
        Arc::new(std::collections::BTreeMap::new()),
        urf::types::station::Id::parse("NJ7P").unwrap(),
        mgmt_tx,
    );
    let (started, graces) = tokio::sync::mpsc::unbounded_channel();
    let service = Service::with_timers(switch, None, None, crate::acks::Tokio, Manual(started));
    let bound =
        urf::listen::bind(&urf::listen::Listen::Tcp("127.0.0.1:0".parse().unwrap())).await.unwrap();
    let address = format!("http://{}", bound.at().unwrap());
    let server = crate::sessions::server(service.clone());
    tokio::spawn(
        async move { urf::listen::serve(service.incoming(bound.incoming()), server).await },
    );
    Served { address, graces }
}

async fn channel(served: &Served) -> Channel {
    for _ in 0..50 {
        if let Ok(channel) =
            tonic::transport::Endpoint::from_shared(served.address.clone()).unwrap().connect().await
        {
            return channel;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never came up");
}

async fn register(
    client: &mut PacketClient<Channel>,
    resume: Option<v1::Client>,
) -> Result<v1::RegisterReply, tonic::Status> {
    client.register(v1::RegisterRequest { resume }).await.map(tonic::Response::into_inner)
}

fn reason(status: &tonic::Status) -> (tonic::Code, String, String) {
    let info = status.get_error_details().error_info().cloned().expect("an ErrorInfo");
    (status.code(), info.domain, info.reason)
}

fn listener(descriptor: Vec<u8>) -> v1::CloseRequest {
    v1::CloseRequest {
        object: Some(v1::close_request::Object::Listener(v1::Listener { descriptor })),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_registers_and_hears_the_instance_the_grace_and_the_retention() {
    let served = served().await;
    let channel = channel(&served).await;
    let reply = register(&mut PacketClient::new(channel.clone()), None).await.unwrap();
    let info = StationClient::new(channel).info(v1::InfoRequest {}).await.unwrap().into_inner();
    assert_eq!(reply.client.unwrap().descriptor.len(), 49);
    assert_eq!(reply.instance.len(), 16);
    assert_eq!(reply.instance, info.instance);
    assert_eq!(reply.grace, Some(prost_types::Duration { seconds: 30, nanos: 0 }));
    assert_eq!(reply.retention, Some(prost_types::Duration { seconds: 300, nanos: 0 }));
    assert!(!reply.resumed);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_station_says_what_it_offers() {
    let served = served().await;
    let info = StationClient::new(channel(&served).await)
        .info(v1::InfoRequest {})
        .await
        .unwrap()
        .into_inner();
    assert!(info.software.starts_with("packetd "));
    assert_eq!((info.ax25, info.netrom, info.rose, info.arngll), (true, false, false, false));
    assert_eq!(info.max_queued, 8);
    assert_eq!(info.keepalive, Some(prost_types::Duration { seconds: 20, nanos: 0 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_has_not_registered_may_do_nothing_but_register() {
    let served = served().await;
    let mut client = PacketClient::new(channel(&served).await);
    let status = client.close(listener(vec![0; 49])).await.unwrap_err();
    assert_eq!(
        reason(&status),
        (tonic::Code::FailedPrecondition, "packet.v1".to_owned(), "NOT_REGISTERED".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_descriptor_not_issued_is_unknown_and_one_of_another_instance_is_stale() {
    let served = served().await;
    let mut client = PacketClient::new(channel(&served).await);
    let reply = register(&mut client, None).await.unwrap();
    let mut forged = reply.client.clone().unwrap().descriptor;
    forged[48] ^= 1;
    let status = client.close(listener(forged)).await.unwrap_err();
    assert_eq!(
        reason(&status),
        (tonic::Code::NotFound, "packet.v1".to_owned(), "UNKNOWN_DESCRIPTOR".to_owned())
    );
    let mut stale = reply.client.unwrap().descriptor;
    stale[0] ^= 0xFF;
    let closed = client.close(listener(stale.clone())).await.unwrap().into_inner();
    assert_eq!(
        closed.found,
        Some(v1::Found { found: Some(v1::found::Found::StaleInstance(v1::StaleInstance {})) })
    );
    let status = register(&mut client, Some(v1::Client { descriptor: stale })).await.unwrap_err();
    assert_eq!(
        reason(&status),
        (tonic::Code::FailedPrecondition, "packet.v1".to_owned(), "STALE_INSTANCE".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_resumes_on_a_new_connection_within_its_grace() {
    let mut served = served().await;
    let first = channel(&served).await;
    let reply = register(&mut PacketClient::new(first.clone()), None).await.unwrap();
    drop(first);
    let (grace, _fire) = served.graces.recv().await.unwrap();
    assert_eq!(grace, Duration::from_secs(30));
    let resumed = register(&mut PacketClient::new(channel(&served).await), reply.client.clone())
        .await
        .unwrap();
    assert!(resumed.resumed);
    assert_eq!(resumed.client, reply.client);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_whose_grace_ends_is_reaped() {
    let mut served = served().await;
    let first = channel(&served).await;
    let reply = register(&mut PacketClient::new(first.clone()), None).await.unwrap();
    drop(first);
    let (_, fire) = served.graces.recv().await.unwrap();
    fire.send(()).unwrap();
    let mut again = PacketClient::new(channel(&served).await);
    for _ in 0..50 {
        match register(&mut again, reply.client.clone()).await {
            Err(status) => {
                assert_eq!(
                    reason(&status),
                    (
                        tonic::Code::NotFound,
                        "packet.v1".to_owned(),
                        "UNKNOWN_DESCRIPTOR".to_owned()
                    )
                );
                return;
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    panic!("the client was never reaped");
}

#[tokio::test(flavor = "multi_thread")]
async fn unregistering_is_idempotent() {
    let served = served().await;
    let mut client = PacketClient::new(channel(&served).await);
    let reply = register(&mut client, None).await.unwrap();
    let unregister = v1::UnregisterRequest { client: reply.client.clone() };
    client.unregister(unregister.clone()).await.unwrap();
    client.unregister(unregister).await.unwrap();
    let status = register(&mut client, reply.client).await.unwrap_err();
    assert_eq!(status.code(), tonic::Code::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_client_holds_no_objects() {
    let served = served().await;
    let channel = channel(&served).await;
    register(&mut PacketClient::new(channel.clone()), None).await.unwrap();
    let objects =
        StationClient::new(channel).objects(v1::ObjectsRequest {}).await.unwrap().into_inner();
    assert_eq!(objects, v1::ObjectsReply::default());
}
