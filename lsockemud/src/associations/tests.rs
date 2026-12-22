// SPDX-License-Identifier: ISC

use urf::types::station::testing::id;

use super::*;

fn user(uid: u32, call: &str) -> User {
    User { uid: Uid::from_raw(uid), id: id(call) }
}

fn configured() -> Handle {
    Handle::new(vec![user(4000, "KZ2X"), user(17, "KZ2X-3")])
}

fn of(associations: &Handle, uid: u32) -> Association {
    associations.of(Uid::from_raw(uid), Privilege::Unprivileged)
}

#[test]
fn the_table_starts_as_configured_with_every_address_allowed_to_a_user_without_one() {
    let associations = configured();
    let expected =
        Table { users: vec![user(4000, "KZ2X"), user(17, "KZ2X-3")], policy: Policy::Allow };
    assert_eq!(associations.table(), expected);
    assert_eq!(of(&associations, 17), Association::Address(id("KZ2X-3")));
    assert_eq!(of(&associations, 18), Association::AnyAddress);
}

#[test]
fn an_association_added_comes_before_those_already_there() {
    let associations = configured();
    assert_eq!(associations.change(Change::Add(user(1000, "G4KLX"))), Ok(()));
    assert_eq!(associations.change(Change::Add(user(1001, "G4KLX-1"))), Ok(()));
    let expected =
        [user(1001, "G4KLX-1"), user(1000, "G4KLX"), user(4000, "KZ2X"), user(17, "KZ2X-3")];
    assert_eq!(associations.table().users, expected);
    assert_eq!(of(&associations, 1000), Association::Address(id("G4KLX")));
}

#[test]
fn a_uid_with_an_association_given_another_is_eexist_and_keeps_its_own() {
    let associations = configured();
    assert_eq!(associations.change(Change::Add(user(17, "G4KLX"))), Err(Errno::EXIST));
    assert_eq!(associations.table().users, [user(4000, "KZ2X"), user(17, "KZ2X-3")]);
}

#[test]
fn the_superuser_given_an_association_is_einval_or_eexist_when_the_configuration_gave_one() {
    let associations = configured();
    assert_eq!(associations.change(Change::Add(user(0, "G4KLX"))), Err(Errno::INVAL));
    assert_eq!(associations.table().users, [user(4000, "KZ2X"), user(17, "KZ2X-3")]);
    let associations = Handle::new(vec![user(0, "KZ2X")]);
    assert_eq!(associations.change(Change::Add(user(0, "G4KLX"))), Err(Errno::EXIST));
}

#[test]
fn an_association_is_removed_by_its_address_whether_added_or_configured() {
    let associations = configured();
    associations.change(Change::Add(user(1000, "G4KLX"))).unwrap();
    assert_eq!(associations.change(Change::Remove(id("G4KLX"))), Ok(()));
    assert_eq!(associations.table().users, [user(4000, "KZ2X"), user(17, "KZ2X-3")]);
    assert_eq!(associations.change(Change::Remove(id("KZ2X"))), Ok(()));
    assert_eq!(associations.table().users, [user(17, "KZ2X-3")]);
}

#[test]
fn an_address_of_two_users_is_the_uid_of_the_newest_and_a_removal_takes_that_one() {
    let associations = configured();
    associations.change(Change::Add(user(1000, "KZ2X"))).unwrap();
    assert_eq!(associations.uid(id("KZ2X")), Some(Uid::from_raw(1000)));
    assert_eq!(associations.change(Change::Remove(id("KZ2X"))), Ok(()));
    assert_eq!(associations.uid(id("KZ2X")), Some(Uid::from_raw(4000)));
}

#[test]
fn removing_an_address_no_user_has_is_enoent() {
    let associations = configured();
    assert_eq!(associations.change(Change::Remove(id("KZ2X-1"))), Err(Errno::NOENT));
    assert_eq!(associations.uid(id("KZ2X-1")), None);
    assert_eq!(associations.table().users, [user(4000, "KZ2X"), user(17, "KZ2X-3")]);
}

#[test]
fn the_policy_block_refuses_only_an_unprivileged_user_with_no_association() {
    let associations = configured();
    assert_eq!(associations.change(Change::Policy(Policy::Block)), Ok(()));
    assert_eq!(associations.table().policy, Policy::Block);
    assert_eq!(of(&associations, 18), Association::Refused);
    assert_eq!(of(&associations, 17), Association::Address(id("KZ2X-3")));
    let privileged = associations.of(Uid::from_raw(18), Privilege::Privileged);
    assert_eq!(privileged, Association::AnyAddress);
    assert_eq!(associations.change(Change::Policy(Policy::Allow)), Ok(()));
    assert_eq!(of(&associations, 18), Association::AnyAddress);
}

#[test]
fn a_change_through_one_handle_is_seen_through_every_other() {
    let associations = configured();
    let other = associations.clone();
    associations.change(Change::Remove(id("KZ2X"))).unwrap();
    assert_eq!(other.table().users, [user(17, "KZ2X-3")]);
}
