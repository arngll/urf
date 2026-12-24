// SPDX-License-Identifier: ISC

use std::time::Duration;

use proptest::prelude::*;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::{Code, Request, Response, Streaming};

use super::*;
use urf::circuit::pair;
use urf::types::station::testing::id;

const WITHIN: Duration = Duration::from_secs(20);

fn who(callsign: &str) -> station::Callsign {
    station::Callsign::new(callsign).unwrap()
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
    assert_eq!(ours.recv().await, Ok(Received::Data(Bytes::from_static(b"Welcome\r\n"))));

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
