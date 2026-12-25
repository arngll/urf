// SPDX-License-Identifier: ISC

use futures_util::FutureExt;
use tonic::metadata::{BinaryMetadataValue, MetadataMap};
use urf::packet::calls::{Ax25, Circuit, Ringing};

use super::super::descriptor::Key;
use super::*;

fn minter(instance: u8) -> Minter {
    Minter::new(Instance([instance; 16]), Key::fixed(9))
}

fn started() -> (Handle, mpsc::UnboundedReceiver<Number>) {
    start(minter(7))
}

fn naming(client: &Client) -> MetadataMap {
    let mut metadata = MetadataMap::new();
    metadata.insert_bin(CLIENT_KEY, BinaryMetadataValue::from_bytes(client.as_ref()));
    metadata
}

fn refusal(contact: Result<Contact, Refused>) -> Option<Refused> {
    contact.err()
}

#[test]
fn a_request_acts_for_the_client_its_metadata_names() {
    let (clients, _ended) = started();
    let (first, second) = (clients.register(), clients.register());
    assert_eq!(clients.contact(&naming(first.client())).unwrap().client(), Number(1));
    assert_eq!(clients.contact(&naming(second.client())).unwrap().client(), Number(2));
}

#[test]
fn a_request_that_names_no_client_is_not_registered() {
    let (clients, _ended) = started();
    assert_eq!(refusal(clients.contact(&MetadataMap::new())), Some(Refused::NotRegistered));
}

#[test]
fn a_client_not_issued_here_is_unknown_and_an_earlier_instances_is_stale() {
    let (clients, _ended) = started();
    let made_up = Client::new(Bytes::from_static(b"made up")).unwrap();
    assert_eq!(refusal(clients.contact(&naming(&made_up))), Some(Refused::UnknownDescriptor));
    let earlier = minter(6).client(Number(1));
    assert_eq!(refusal(clients.contact(&naming(&earlier))), Some(Refused::StaleInstance));
}

#[test]
fn a_client_ends_with_its_registration_and_no_other_does() {
    let (clients, mut ended) = started();
    let (first, second) = (clients.register(), clients.register());
    let (one, two) = (naming(first.client()), naming(second.client()));
    let (first_is, second_is) =
        (clients.contact(&one).unwrap().ended(), clients.contact(&two).unwrap().ended());
    assert_eq!(ended.recv().now_or_never(), None);
    drop(first);
    assert_eq!(ended.recv().now_or_never(), Some(Some(Number(1))));
    assert_eq!(ended.recv().now_or_never(), None);
    assert_eq!((first_is.is_cancelled(), second_is.is_cancelled()), (true, false));
    assert_eq!(refusal(clients.contact(&one)), Some(Refused::NotRegistered));
    assert_eq!(clients.contact(&two).unwrap().client(), Number(2));
}

#[test]
fn an_object_is_its_owners_alone_and_numbers_are_never_used_twice() {
    let (clients, _ended) = started();
    let (one, two) = (clients.register(), clients.register());
    let owner = clients.contact(&naming(one.client())).unwrap();
    let theirs = clients.contact(&naming(two.client())).unwrap();
    let names = clients.issue(owner.client()).unwrap();
    assert_eq!(names, Names { number: Number(3), owner: Number(1) });
    let circuit: Circuit<Ax25> = clients.name(names);
    assert_eq!(owner.ours(&circuit), Ok(Number(3)));
    assert_eq!(theirs.ours(&circuit), Err(Refused::UnknownDescriptor));
    let as_ringing = Ringing::<Ax25>::new(Bytes::copy_from_slice(circuit.as_ref()));
    assert_eq!(owner.ours(&as_ringing), Err(Refused::UnknownDescriptor));
    assert_eq!(clients.issue(owner.client()).unwrap().number, Number(4));
    drop(one);
    assert_eq!(clients.issue(owner.client()), Err(Refused::NotRegistered));
}

#[test]
fn the_provider_says_its_instance() {
    let (clients, _ended) = started();
    assert_eq!(clients.instance(), Instance([7; 16]));
}
