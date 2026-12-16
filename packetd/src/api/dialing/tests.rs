// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use bytes::Bytes;
use protocol::netrom::routing::Via;
use urf::types::station::testing::id;
use urf::wire::Settings;
use urf::wire::station::Instance;

use super::*;
use crate::acks::Tokio;
use crate::api::descriptor::{Key, Minter};
use crate::api::{clients, service};
use crate::port;
use crate::session::{Closed, Progress};

const VHF: port::Num = port::num(1);

fn link(beneath: Beneath) -> Link {
    assert_eq!(beneath, Beneath::Neighbor(Via { id: id("W7AAA"), port: VHF }));
    port::loopback_link()
}

#[test]
fn a_call_that_never_connected_says_why_in_its_protocols_terms() {
    let refused = Cause::Protocol(ax25::NotConnected::Refused);
    assert_eq!(Ax25::failed(Closed::Normal), refused);
    assert_eq!(Ax25::failed(Closed::Timeout), Cause::Protocol(ax25::NotConnected::TimedOut));
    let rejected = Cause::Protocol(ax25::NotConnected::FrameReject);
    assert_eq!(Ax25::failed(Closed::FrameReject), rejected);
    assert_eq!(Ax25::failed(Closed::AlreadyLinked), Cause::Local(Local::AlreadyLinked));

    let refused = Cause::Protocol(netrom::NotConnected::Refused);
    assert_eq!(Netrom::failed(Closed::Busy), refused);
    assert_eq!(Netrom::failed(Closed::Timeout), Cause::Protocol(netrom::NotConnected::TimedOut));

    let cleared = |cause, diagnostic, local| {
        let cause = rose::Cause { cause, diagnostic };
        Cause::Protocol(rose::Cleared { cause, local, failed_at: None })
    };
    let busy = Closed::Cleared { cause: 1, diagnostic: 7, failed_at: None, local: false };
    assert_eq!(Rose::failed(busy), cleared(1, 7, false));
    assert_eq!(Rose::failed(Closed::Timeout), cleared(0, 0, true));
    assert_eq!(Rose::failed(Closed::Busy), Cause::Local(Local::NoRoom));
    assert_eq!(Rose::failed(Closed::NoRoute), Cause::Local(Local::NoRoute));
}

#[test]
fn the_first_neighbors_link_coming_up_is_progress_above_ax25() {
    let via = Via { id: id("W7AAA"), port: VHF };
    let linked = NeighborLinked { neighbor: id("W7AAA"), link: port::loopback_link() };
    let to_node = netrom::Dial {
        destination: netrom::Called::Node(id("W1AW")),
        user: id("N7LEM"),
        through: None,
        options: Settings::default(),
    };
    let said = Netrom::progress(Progress::Linked(via), &to_node, link);
    assert_eq!(said, Some(netrom::Progress::Linked(linked.clone())));
    let said = Netrom::progress(Progress::Attempt { number: 2, of: 3 }, &to_node, link);
    assert_eq!(said, Some(netrom::Progress::Attempt(Attempt { number: 2, of: 3 })));

    let to_address = rose::Dial {
        destination: urf::types::rose::Address::parse_str("2043651001").unwrap(),
        called: None,
        user: id("N7LEM"),
        via: rose::Path::DIRECT,
        options: Settings::default(),
    };
    let said = Rose::progress(Progress::Linked(via), &to_address, link);
    assert_eq!(said, Some(rose::Progress::Linked(linked)));
}

#[test]
fn a_client_that_is_reaped_takes_its_request_ids_with_it_and_no_others() {
    let id = |id: &'static [u8]| RequestId::new(Bytes::from_static(id)).unwrap();
    let requests = Requests::default();
    let (theirs, others) = ((Number(1), id(b"a")), (Number(2), id(b"a")));
    requests.held().extend([
        (theirs, Number(3)),
        ((Number(1), id(b"b")), Number(4)),
        (others.clone(), Number(5)),
    ]);
    requests.reap(Number(1));
    assert_eq!(*requests.held(), HashMap::from([(others, Number(5))]));
}

#[tokio::test]
async fn a_dial_refused_after_it_is_named_says_why_and_holds_nothing() {
    let minter = Minter::new(Instance([7; 16]), Key::fixed(9));
    let (clients, _reaped) = clients::start(minter, service::RETENTION, Arc::new(Tokio));
    clients.register(None).unwrap();
    let table = Arc::new(Table::<Ax25>::new(clients, Arc::new(Tokio)));
    let requests = Arc::new(Requests::default());
    let (management, _managed) = crossbeam_channel::unbounded();
    let switch = switch::Handle::new(Arc::new(BTreeMap::new()), id("KZ2X"), management);
    let (refuse, refused) = oneshot::channel();
    let request = (Number(1), RequestId::new(Bytes::from_static(b"a")).unwrap());
    let setup = Setup {
        request: request.clone(),
        dial: ax25::Dial {
            destination: id("W1AW"),
            source: id("KZ2X"),
            via: ax25::Path::DIRECT,
            port: None,
            mode: None,
            options: Settings::default(),
        },
        placing: Box::pin(async move { Err(NotPlaced::Refused(refused.await.unwrap())) }),
        table: Arc::clone(&table),
        requests: Arc::clone(&requests),
        switch,
    };
    let (number, handle) = start(setup, std::future::pending()).unwrap();
    requests.held().insert(request, number);
    assert!(table.dialed(number).is_ok());

    let (events, _said) = mpsc::unbounded_channel();
    let followed = handle.follow(Following { events, replaced: CancellationToken::new() });
    refuse.send(Status::aborted("several ports")).unwrap();
    let why = followed.await.expect("an answer").unwrap_err();
    assert_eq!((why.code(), why.message()), (tonic::Code::Aborted, "several ports"));
    assert_eq!(table.dialed(number).err(), Some(Refused::Forgotten));
    assert!(requests.held().is_empty());
}
