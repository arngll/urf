// SPDX-License-Identifier: ISC

use urf::arngll::testing::ham;

use super::*;

fn mtu(octets: u16) -> PhyMtu {
    PhyMtu::new(octets).unwrap()
}

#[test]
fn the_smallest_mtu_in_force_holds_until_its_station_says_otherwise_or_is_silent_an_hour() {
    let start = Instant::now();
    let at = |minutes: u64| start + Duration::from_secs(60 * minutes);
    let mut mtus = Mtus::default();
    assert_eq!(mtus.smallest(), None);
    mtus.heard(ham("KZ2X"), Some(mtu(200)), at(0));
    mtus.heard(ham("N7LEM"), Some(mtu(150)), at(10));
    assert_eq!(mtus.smallest(), Some(mtu(150)));
    mtus.heard(ham("N7LEM"), Some(mtu(220)), at(20));
    assert_eq!(mtus.smallest(), Some(mtu(200)));
    mtus.lapse(at(59));
    assert_eq!(mtus.smallest(), Some(mtu(200)));
    mtus.lapse(at(60));
    assert_eq!(mtus.smallest(), Some(mtu(220)));
    mtus.heard(ham("N7LEM"), None, at(61));
    assert_eq!(mtus.smallest(), None);
}

#[test]
fn no_more_stations_are_remembered_than_there_is_room_for() {
    let now = Instant::now();
    let mut mtus = Mtus::default();
    for n in 0..MOST_STATIONS {
        mtus.heard(ham(&format!("K{n:03}")), Some(mtu(200)), now);
    }
    mtus.heard(ham("N7LEM"), Some(mtu(130)), now);
    assert_eq!(mtus.smallest(), Some(mtu(200)), "there is no room for another");
    mtus.heard(ham("K000"), Some(mtu(140)), now);
    assert_eq!(mtus.smallest(), Some(mtu(140)), "one remembered is heard again");
}
