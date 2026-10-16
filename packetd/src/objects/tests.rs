// SPDX-License-Identifier: ISC

use urf::listen::Connection;

use super::*;

const INSTANCE: Instance = Instance([7; 16]);
const KEY: Key = Key([9; 64]);

fn table() -> Table {
    Table::new(INSTANCE, KEY)
}

fn on(n: u64) -> Connection {
    Connection::from(n)
}

fn registered(table: &mut Table, connection: Connection) -> Vec<u8> {
    let (registered, lapse) = table.register(connection, None).unwrap();
    assert_eq!(lapse, None);
    assert!(!registered.resumed);
    registered.client
}

fn tampered(mut descriptor: Vec<u8>, at: usize) -> Vec<u8> {
    descriptor[at] ^= 1;
    descriptor
}

#[test]
fn a_client_descriptor_names_the_instance_its_kind_its_number_and_its_owner() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    assert_eq!(client.len(), 49);
    assert_eq!(&client[..16], &[7; 16]);
    assert_eq!(client[16], 1);
    assert_eq!(&client[17..25], &1u64.to_be_bytes());
    assert_eq!(&client[25..33], &1u64.to_be_bytes());
}

#[test]
fn a_connection_acts_for_the_client_it_registered_and_no_other_does() {
    let mut table = table();
    registered(&mut table, on(1));
    assert_eq!(table.client_of(on(1)), Ok(Number(1)));
    assert_eq!(table.client_of(on(2)), Err(Refused::NotRegistered));
}

#[test]
fn a_client_resumed_on_another_connection_is_acted_for_there_alone() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    let (resumed, lapse) = table.register(on(2), Some(&client)).unwrap();
    assert_eq!(lapse, None);
    assert_eq!((resumed.client, resumed.resumed), (client, true));
    assert_eq!(table.client_of(on(2)), Ok(Number(1)));
    assert_eq!(table.client_of(on(1)), Err(Refused::NotRegistered));
}

#[test]
fn a_descriptor_not_issued_here_is_unknown_and_one_of_another_instance_is_stale() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    let mut other = Table::new(Instance([8; 16]), Key([1; 64]));
    let theirs = registered(&mut other, on(1));
    assert_eq!(
        table.register(on(2), Some(&tampered(client.clone(), 48))),
        Err(Refused::UnknownDescriptor)
    );
    assert_eq!(
        table.register(on(2), Some(&tampered(client.clone(), 20))),
        Err(Refused::UnknownDescriptor)
    );
    assert_eq!(table.register(on(2), Some(&client[..48])), Err(Refused::UnknownDescriptor));
    assert_eq!(table.register(on(2), Some(&theirs)), Err(Refused::StaleInstance));
}

#[test]
fn numbers_are_never_used_twice() {
    let mut table = table();
    let first = registered(&mut table, on(1));
    table.unregister(&first).unwrap();
    registered(&mut table, on(2));
    assert_eq!(table.client_of(on(2)), Ok(Number(2)));
}

#[test]
fn unregistering_reaps_at_once_and_again_is_no_error() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    assert_eq!(table.unregister(&client), Ok(()));
    assert_eq!(table.client_of(on(1)), Err(Refused::NotRegistered));
    assert_eq!(table.unregister(&client), Ok(()));
    assert_eq!(table.register(on(1), Some(&client)), Err(Refused::UnknownDescriptor));
    assert_eq!(table.unregister(&tampered(client, 40)), Err(Refused::UnknownDescriptor));
}

#[test]
fn a_client_no_connection_acts_for_is_reaped_when_its_grace_ends() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    let lapse = table.connection_lost(on(1)).unwrap();
    assert!(table.lapsed(lapse));
    assert_eq!(table.register(on(2), Some(&client)), Err(Refused::UnknownDescriptor));
}

#[test]
fn a_client_resumed_within_its_grace_is_not_reaped_when_it_ends() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    let lapse = table.connection_lost(on(1)).unwrap();
    table.register(on(2), Some(&client)).unwrap();
    assert!(!table.lapsed(lapse));
    assert_eq!(table.client_of(on(2)), Ok(Number(1)));
}

#[test]
fn a_connection_that_acted_for_nobody_starts_no_grace() {
    let mut table = table();
    assert_eq!(table.connection_lost(on(1)), None);
}

#[test]
fn a_connection_that_registers_anew_leaves_its_old_client_to_its_grace() {
    let mut table = table();
    registered(&mut table, on(1));
    let (_, lapse) = table.register(on(1), None).unwrap();
    let lapse = lapse.unwrap();
    assert_eq!(table.client_of(on(1)), Ok(Number(2)));
    assert!(table.lapsed(lapse));
}

#[test]
fn an_object_is_named_by_its_owner_alone() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    let mut other = Table::new(Instance([8; 16]), Key([1; 64]));
    let (_, theirs) = other.issue_for(Number(1), Kind::Listener);
    let (number, ours) = table.issue_for(table.client_of(on(1)).unwrap(), Kind::Listener);
    assert_eq!(table.named(on(2), Kind::Listener, &ours), Err(Refused::NotRegistered));
    assert_eq!(table.named(on(1), Kind::Listener, &ours), Ok(Named::Ours(number)));
    assert_eq!(table.named(on(1), Kind::Bind, &ours), Err(Refused::UnknownDescriptor));
    assert_eq!(table.named(on(1), Kind::Listener, &client), Err(Refused::UnknownDescriptor));
    assert_eq!(table.named(on(1), Kind::Listener, &theirs), Ok(Named::Stale));
    let (_, someone_elses) = table.issue_for(Number(5), Kind::Listener);
    assert_eq!(table.named(on(1), Kind::Listener, &someone_elses), Err(Refused::UnknownDescriptor));
}

#[test]
fn a_reaped_client_is_reported_once() {
    let mut table = table();
    let client = registered(&mut table, on(1));
    table.unregister(&client).unwrap();
    table.unregister(&client).unwrap();
    assert_eq!(table.take_reaped(), vec![Number(1)]);
    assert_eq!(table.take_reaped(), Vec::<Number>::new());
}
