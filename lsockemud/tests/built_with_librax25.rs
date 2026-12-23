// SPDX-License-Identifier: ISC

use testkit::process::env_path;
use tokio::process::Command;
use urf::types::station;

mod support;

#[test]
#[ignore = "builds librax25 and call: tools/interop.sh"]
fn a_call_built_from_source_with_librax25_alone_connects_to_a_station_and_exchanges_text() {
    let near = support::Lsockemud::start();
    let far = support::far_station(&near);
    let call = Command::new(env_path("AX25APPS_LIBRAX25_PREFIX").join("bin/call"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let conversation = runtime.block_on(support::converse_through(call, &near, &far));
    assert_eq!(conversation.echoed, "hello from call\n");
    assert!(conversation.status.success(), "{}: {}", conversation.status, conversation.stderr);
    assert_eq!(conversation.rest, "");
    assert_eq!(conversation.stderr, "");
    assert_eq!(conversation.far.caller, station::Id::try_from("KZ2X-1").unwrap());
    assert_eq!(conversation.far.heard, [&b"hello from call\r"[..]]);
}
