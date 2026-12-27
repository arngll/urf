// SPDX-License-Identifier: ISC

use std::time::Duration;

use proptest::prelude::*;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::{Code, Request, Response, Streaming};

use super::*;
use urf::circuit::pair;
use urf::station::testing::id;

const WITHIN: Duration = Duration::from_secs(20);

fn who(callsign: &str) -> station::Callsign {
    callsign.parse().unwrap()
}

#[test]
fn a_party_that_is_malformed_is_refused_with_what_is_wrong() {
    let refused = |party: v1::Party| Party::try_from(party).unwrap_err().to_string();
    let operator = |callsign: &str| {
        let operator = v1::Operator { callsign: callsign.to_owned() };
        v1::Party { party: Some(v1::party::Party::Operator(operator)) }
    };
    let caller = |id: &str, protocol: &str| {
        let (id, protocol) = (id.to_owned(), protocol.to_owned());
        let caller = v1::Caller { id, protocol, local_echo: false };
        v1::Party { party: Some(v1::party::Party::Caller(caller)) }
    };
    assert_eq!(refused(v1::Party { party: None }), "party: is absent");
    assert_eq!(refused(operator("")), "callsign: callsign is empty");
    assert_eq!(refused(caller("KZ2X-16", "telnet")), "id: SSID out of range (0-15): 16");
    assert_eq!(refused(caller("KZ2X", "gopher")), "protocol: \"gopher\" names no protocol");
}

fn party() -> impl Strategy<Value = Party> {
    let protocol = prop_oneof![Just(Protocol::Telnet), Just(Protocol::Ssh), Just(Protocol::Ax25)];
    let callsign = "[A-Z]{1,2}[0-9][A-Z]{1,3}";
    prop_oneof![
        callsign.prop_map(|callsign| Party::Operator(who(&callsign))),
        (callsign, 0u8..16, protocol, any::<bool>()).prop_map(
            |(callsign, ssid, protocol, local_echo)| Party::Caller {
                id: id(&format!("{callsign}-{ssid}")),
                protocol,
                local_echo,
            }
        ),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_party_comes_back(party in party()) {
        prop_assert_eq!(Party::try_from(v1::Party::from(party)).ok(), Some(party));
    }

    #[test]
    fn any_party_parses_or_is_refused(
        id in ".{0,12}", protocol in ".{0,12}", local_echo in any::<bool>(),
    ) {
        let operator = v1::Operator { callsign: id.clone() };
        let caller = v1::Caller { id, protocol, local_echo };
        let _ = Party::try_from(v1::Party { party: Some(v1::party::Party::Operator(operator)) });
        let _ = Party::try_from(v1::Party { party: Some(v1::party::Party::Caller(caller)) });
    }
}

struct Station {
    heard: mpsc::UnboundedSender<v1::attach_request::Said>,
}

#[tonic::async_trait]
impl v1::tty_link_server::TtyLink for Station {
    type AttachStream = tokio_stream::wrappers::ReceiverStream<Result<v1::AttachReply, Status>>;

    async fn attach(
        &self,
        request: Request<Streaming<v1::AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let (replies, shown) = mpsc::channel(4);
        let heard = self.heard.clone();
        let mut requests = request.into_inner();
        tokio::spawn(async move {
            let reply = v1::AttachReply { data: b"Welcome\r\n".to_vec() };
            replies.send(Ok(reply)).await.unwrap();
            while let Ok(Some(request)) = requests.message().await {
                heard.send(request.said.unwrap()).unwrap();
            }
            let reply = v1::AttachReply { data: b"73\r\n".to_vec() };
            let _ = replies.send(Ok(reply)).await;
        });
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(shown)))
    }
}

async fn next<T>(received: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(WITHIN, received.recv()).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_party_says_who_it_is_then_what_it_types_and_hears_the_station_until_it_hangs_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ttylink.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (heard, mut said) = mpsc::unbounded_channel();
    let server = v1::tty_link_server::TtyLinkServer::new(Station { heard });
    let router = tonic::transport::Server::builder().add_service(server);
    tokio::spawn(router.serve_with_incoming(UnixListenerStream::new(listener)));

    let (mut ours, theirs) = pair(8);
    let party = Party::Caller { id: id("W1AW"), protocol: Protocol::Telnet, local_echo: true };
    let attached = attach(&Address::Unix(path), party, theirs).await.unwrap();
    let carried = tokio::spawn(attached.carry());
    assert_eq!(ours.recv().await, Received::Data(Bytes::from_static(b"Welcome\r\n")));

    ours.send(Bytes::from_static(b"hello\r")).await.unwrap();
    let sender = ours.sender();
    sender.set_terminal(Terminal::Binary(true)).await.unwrap();
    sender.set_terminal(Terminal::LocalEcho(false)).await.unwrap();
    ours.send(Bytes::from_static(b"bye\r")).await.unwrap();
    let caller =
        v1::Caller { id: "W1AW".to_owned(), protocol: "telnet".to_owned(), local_echo: true };
    let party = v1::Party { party: Some(v1::party::Party::Caller(caller)) };
    use v1::attach_request::Said;
    assert_eq!(next(&mut said).await, Said::Party(party));
    assert_eq!(next(&mut said).await, Said::Data(b"hello\r".to_vec()));
    assert_eq!(next(&mut said).await, Said::LocalEcho(false));
    assert_eq!(next(&mut said).await, Said::Data(b"bye\r".to_vec()));

    ours.disconnect();
    tokio::time::timeout(WITHIN, carried).await.expect("the conversation ends").unwrap();
}

#[tokio::test]
async fn a_station_that_does_not_answer_leaves_the_party_unattached() {
    let nobody = Address::Unix("/nonexistent/ttylink.sock".into());
    let (_ours, theirs) = pair(8);
    let refused = attach(&nobody, Party::Operator(who("KZ2X")), theirs).await.err().unwrap();
    assert_eq!(refused.code(), Code::Unavailable);
}

struct Attaching {
    requests: Streaming<v1::AttachRequest>,
    replies: mpsc::Sender<Result<v1::AttachReply, Status>>,
}

struct IdleStation {
    attaching: mpsc::UnboundedSender<Attaching>,
}

#[tonic::async_trait]
impl v1::tty_link_server::TtyLink for IdleStation {
    type AttachStream = tokio_stream::wrappers::ReceiverStream<Result<v1::AttachReply, Status>>;

    async fn attach(
        &self,
        request: Request<Streaming<v1::AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        let (replies, shown) = mpsc::channel(4);
        self.attaching.send(Attaching { requests: request.into_inner(), replies }).unwrap();
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(shown)))
    }
}

async fn attached_to_idle_station(party: Circuit) -> (Attached, Attaching) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ttylink.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (attaching, mut attachings) = mpsc::unbounded_channel();
    let server = v1::tty_link_server::TtyLinkServer::new(IdleStation { attaching });
    let router = tonic::transport::Server::builder().add_service(server);
    tokio::spawn(router.serve_with_incoming(UnixListenerStream::new(listener)));
    let operator = Party::Operator(who("KZ2X"));
    let attached = attach(&Address::Unix(path), operator, party).await.unwrap();
    (attached, next(&mut attachings).await)
}

#[tokio::test(start_paused = true)]
async fn a_party_who_hangs_up_leaves_a_station_that_reads_nothing_after_a_minute() {
    let (ours, theirs) = pair(8);
    let (attached, station) = attached_to_idle_station(theirs).await;
    ours.send(Bytes::from_static(b"hello\r")).await.unwrap();
    ours.disconnect();
    let hung_up = tokio::time::Instant::now();
    attached.carry().await;
    assert_eq!(hung_up.elapsed(), Duration::from_secs(60));
    tokio::time::timeout(WITHIN, station.replies.closed()).await.expect("the station is told");
}

#[tokio::test(start_paused = true)]
async fn a_station_with_no_room_for_what_a_party_typed_is_told_when_the_call_is_dropped() {
    let (ours, theirs) = pair(1);
    let (attached, station) = attached_to_idle_station(theirs).await;
    let typed = Bytes::from(vec![b'x'; 64 * 1024]);
    let within = Duration::from_secs(1);
    while tokio::time::timeout(within, ours.send(typed.clone())).await.is_ok() {}
    ours.disconnect();
    attached.carry().await;
    tokio::time::timeout(WITHIN, station.replies.closed()).await.expect("the station is told");
}

#[tokio::test(start_paused = true)]
async fn a_reply_after_a_party_hangs_up_does_not_cut_off_what_it_typed() {
    let (ours, theirs) = pair(8);
    let (attached, station) = attached_to_idle_station(theirs).await;
    let Attaching { mut requests, replies } = station;
    ours.send(Bytes::from_static(b"73\r")).await.unwrap();
    ours.disconnect();
    let hung_up = tokio::time::Instant::now();
    let carried = tokio::spawn(attached.carry());
    replies.send(Ok(v1::AttachReply { data: b"73\r\n".to_vec() })).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!replies.is_closed());
    let mut said = Vec::new();
    while let Some(request) = requests.message().await.unwrap() {
        said.push(request.said.unwrap());
    }
    use v1::attach_request::Said;
    let operator = v1::Operator { callsign: "KZ2X".to_owned() };
    let party = v1::Party { party: Some(v1::party::Party::Operator(operator)) };
    assert_eq!(said, [Said::Party(party), Said::Data(b"73\r".to_vec())]);
    drop(replies);
    carried.await.unwrap();
    assert_eq!(hung_up.elapsed(), Duration::from_secs(1));
}
