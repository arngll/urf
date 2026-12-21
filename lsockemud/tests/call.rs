// SPDX-License-Identifier: ISC

use testkit::packetd::{Packetd, Station};
use urf::types::station;

mod support;

#[test]
#[ignore = "builds libax25 and call: tools/interop.sh"]
fn call_connects_through_lsockemud_to_a_station_on_the_ether_and_exchanges_text() {
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let conversation = runtime.block_on(support::converse(&near, &far));
    assert_eq!(conversation.echoed, "hello from call\n");
    assert!(conversation.status.success(), "{}: {}", conversation.status, conversation.stderr);
    assert_eq!(conversation.rest, "");
    assert_eq!(conversation.stderr, "");
    assert_eq!(conversation.far.caller, station::Id::try_from("KZ2X-1").unwrap());
    assert_eq!(conversation.far.heard, [&b"hello from call\r"[..]]);
}
