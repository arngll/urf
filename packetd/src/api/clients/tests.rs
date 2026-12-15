// SPDX-License-Identifier: ISC

use futures_util::FutureExt;
use tonic::metadata::{BinaryMetadataValue, MetadataMap};
use urf::wire::calls::{Ax25, Circuit, Ringing};

use super::super::descriptor::Key;
use super::*;

const GRACE: Duration = Duration::from_secs(30);

fn minter(instance: u8) -> Minter {
    Minter::new(Instance([instance; 16]), Key::fixed(9))
}

fn started() -> (Handle, mpsc::UnboundedReceiver<Number>) {
    start(minter(7), GRACE, Arc::new(crate::acks::Tokio))
}

fn naming(client: &Client) -> MetadataMap {
    let mut metadata = MetadataMap::new();
    metadata.insert_bin(CLIENT_KEY, BinaryMetadataValue::from_bytes(client.as_ref()));
    metadata
}

fn refusal(contact: Result<Contact, Refused>) -> Option<Refused> {
    contact.err()
}

#[tokio::test]
async fn a_request_acts_for_the_client_its_metadata_names() {
    let (clients, _reaped) = started();
    let first = clients.register(None).unwrap();
    let second = clients.register(None).unwrap();
    assert!(!first.resumed && !second.resumed);
    assert_eq!(clients.contact(&naming(&first.client)).unwrap().client(), Number(1));
    assert_eq!(clients.contact(&naming(&second.client)).unwrap().client(), Number(2));
}

#[tokio::test]
async fn a_request_that_names_no_client_is_not_registered() {
    let (clients, _reaped) = started();
    assert_eq!(refusal(clients.contact(&MetadataMap::new())), Some(Refused::NotRegistered));
    assert_eq!(clients.unregister(&MetadataMap::new()), Err(Refused::NotRegistered));
}

#[tokio::test]
async fn a_client_not_issued_here_is_unknown_and_an_earlier_instances_is_stale() {
    let (clients, _reaped) = started();
    let made_up = Client::new(Bytes::from_static(b"made up")).unwrap();
    assert_eq!(refusal(clients.contact(&naming(&made_up))), Some(Refused::UnknownDescriptor));
    assert_eq!(clients.register(Some(&made_up)), Err(Refused::UnknownDescriptor));
    let earlier = minter(6).client(Number(1));
    assert_eq!(refusal(clients.contact(&naming(&earlier))), Some(Refused::StaleInstance));
    assert_eq!(clients.register(Some(&earlier)), Err(Refused::StaleInstance));
}

#[tokio::test(start_paused = true)]
async fn a_client_out_of_contact_for_the_grace_period_is_reaped() {
    let (clients, mut reaped) = started();
    let client = clients.register(None).unwrap().client;
    tokio::time::sleep(GRACE - Duration::from_secs(1)).await;
    assert_eq!(reaped.recv().now_or_never(), None);
    assert_eq!(reaped.recv().await, Some(Number(1)));
    assert_eq!(refusal(clients.contact(&naming(&client))), Some(Refused::NotRegistered));
}

#[tokio::test(start_paused = true)]
async fn any_request_puts_a_client_back_in_contact() {
    let (clients, mut reaped) = started();
    let client = clients.register(None).unwrap().client;
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_secs(20)).await;
        drop(clients.contact(&naming(&client)).unwrap());
    }
    assert_eq!(reaped.recv().now_or_never(), None);
    let before = tokio::time::Instant::now();
    assert_eq!(reaped.recv().await, Some(Number(1)));
    assert_eq!(before.elapsed(), GRACE);
}

#[tokio::test(start_paused = true)]
async fn a_client_with_a_stream_open_is_in_contact_whatever_else_ends() {
    let (clients, mut reaped) = started();
    let client = clients.register(None).unwrap().client;
    let stream = clients.contact(&naming(&client)).unwrap();
    drop(clients.contact(&naming(&client)).unwrap());
    tokio::time::sleep(GRACE * 10).await;
    assert_eq!(reaped.recv().now_or_never(), None);
    drop(stream);
    assert_eq!(reaped.recv().await, Some(Number(1)));
}

#[tokio::test(start_paused = true)]
async fn resuming_a_client_replaces_the_streams_it_had_open_and_no_later_one() {
    let (clients, _reaped) = started();
    let client = clients.register(None).unwrap().client;
    let left_behind = clients.contact(&naming(&client)).unwrap();
    assert_eq!(left_behind.replaced().now_or_never(), None);
    let resumed = clients.register(Some(&client)).unwrap();
    assert_eq!(resumed, Registered { client: client.clone(), resumed: true });
    assert_eq!(left_behind.replaced().now_or_never(), Some(()));
    let opened = clients.contact(&naming(&client)).unwrap();
    assert_eq!(opened.replaced().now_or_never(), None);
    assert_eq!(opened.client(), Number(1));
}

#[tokio::test(start_paused = true)]
async fn a_client_already_reaped_is_not_resumed_but_made_anew() {
    let (clients, mut reaped) = started();
    let client = clients.register(None).unwrap().client;
    assert_eq!(reaped.recv().await, Some(Number(1)));
    let anew = clients.register(Some(&client)).unwrap();
    assert!(!anew.resumed);
    assert_ne!(anew.client, client);
    assert_eq!(clients.contact(&naming(&anew.client)).unwrap().client(), Number(2));
}

#[tokio::test]
async fn unregistering_reaps_at_once_and_again_is_no_error() {
    let (clients, mut reaped) = started();
    let client = clients.register(None).unwrap().client;
    let open = clients.contact(&naming(&client)).unwrap();
    assert_eq!(clients.unregister(&naming(&client)), Ok(()));
    assert_eq!(clients.unregister(&naming(&client)), Ok(()));
    drop(open);
    assert_eq!(reaped.recv().await, Some(Number(1)));
    assert_eq!(reaped.recv().now_or_never(), None);
}

#[tokio::test]
async fn an_object_is_its_owners_alone_and_numbers_are_never_used_twice() {
    let (clients, _reaped) = started();
    let mine = clients.register(None).unwrap().client;
    let theirs = clients.register(None).unwrap().client;
    let mine = clients.contact(&naming(&mine)).unwrap();
    let theirs = clients.contact(&naming(&theirs)).unwrap();
    let names = clients.issue(mine.client()).unwrap();
    assert_eq!(names, Names { number: Number(3), owner: Number(1) });
    let circuit: Circuit<Ax25> = clients.name(names);
    assert_eq!(mine.ours(&circuit), Ok(Number(3)));
    assert_eq!(theirs.ours(&circuit), Err(Refused::UnknownDescriptor));
    let as_ringing = Ringing::<Ax25>::new(Bytes::copy_from_slice(circuit.as_ref()));
    assert_eq!(mine.ours(&as_ringing), Err(Refused::UnknownDescriptor));
    assert_eq!(clients.issue(mine.client()).unwrap().number, Number(4));
}

#[tokio::test]
async fn nothing_is_issued_to_a_client_that_has_been_reaped() {
    let (clients, _reaped) = started();
    let client = clients.register(None).unwrap().client;
    let contact = clients.contact(&naming(&client)).unwrap();
    clients.unregister(&naming(&client)).unwrap();
    assert_eq!(clients.issue(contact.client()), Err(Refused::NotRegistered));
}

#[tokio::test]
async fn the_provider_says_its_instance_and_grace() {
    let (clients, _reaped) = started();
    assert_eq!((clients.instance(), clients.grace()), (Instance([7; 16]), GRACE));
}
