// SPDX-License-Identifier: ISC

use urf::station::testing::id;

use super::*;
use crate::listener::{Address, Kind, Listing, Ports, Takes};
use crate::switch::Owner;

const VHF: port::Num = port::num(1);

fn station_with_0xcc_listed(taps: Taps) -> Carries {
    let listeners = Listeners::new();
    let takes = Takes::Only(Listing { octets: [0xCC].into(), peers: vec![] });
    listeners.bind(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, takes);
    Carries::Station(Unlisted { listeners, taps, address: id("NJ7P"), port: VHF })
}

fn checked(carries: &Carries, pids: [u8; 6]) -> [Result<(), NotCarried>; 6] {
    pids.map(|pid| carries.check(Pid::from(pid)))
}

const PIDS: [u8; 6] = [0xF0, 0xCC, 0xCD, 0x01, 0x08, 0xCF];

#[test]
fn a_circuit_that_carries_one_pid_carries_no_other() {
    let carries = Carries::default();
    assert!(!carries.every_pid());
    assert_eq!(checked(&carries, PIDS), [Err(NotCarried::OnePid); 6]);
}

#[test]
fn a_stations_circuit_carries_every_pid_but_those_listed_and_the_providers() {
    let carries = station_with_0xcc_listed(Taps::default());
    assert!(carries.every_pid());
    let expected = [
        Ok(()),
        Err(NotCarried::Listed),
        Ok(()),
        Err(NotCarried::Providers),
        Err(NotCarried::Providers),
        Err(NotCarried::Providers),
    ];
    assert_eq!(checked(&carries, PIDS), expected);
}

#[test]
fn flexnets_pid_is_the_providers_on_a_station_that_does_flexnet_and_no_other() {
    let (flexnet, _tapped) = crossbeam_channel::bounded(1);
    let doing = Taps([(Owner::Flexnet, flexnet.into())].into());
    let check = |taps| station_with_0xcc_listed(taps).check(Pid::FlexNet);
    assert_eq!(check(Taps::default()), Ok(()));
    assert_eq!(check(doing), Err(NotCarried::Providers));
}

#[test]
fn a_circuit_through_a_digipeater_carries_every_pid_but_a_segments() {
    let carries = Carries::Digipeated;
    assert!(carries.every_pid());
    let expected = [Ok(()), Ok(()), Ok(()), Ok(()), Err(NotCarried::Providers), Ok(())];
    assert_eq!(checked(&carries, PIDS), expected);
}

#[test]
fn a_circuit_put_through_to_a_user_carries_every_pid() {
    let carries = Carries::RoseUser { link_resets: true };
    assert!(carries.every_pid());
    assert_eq!(checked(&carries, PIDS), [Ok(()); 6]);
}

#[test]
fn a_stream_carries_one_pid_and_is_what_the_kind_of_circuit_asked_for_says() {
    use urf::packet::wire::Kind;
    let carries = Carries::from(Kind::Stream);
    assert!(carries.is_stream() && !carries.every_pid());
    assert_eq!(checked(&carries, PIDS), [Err(NotCarried::OnePid); 6]);
    let carries = Carries::from(Kind::Packet);
    assert!(!carries.is_stream() && !carries.every_pid());
}
