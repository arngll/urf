// SPDX-License-Identifier: ISC

use testkit::process::env_path;
use urf::types::station;
use urf::wire::rose;

mod support;
use support::{Caller, FAR_X121, Listener, NEAR_X121, PATIENCE, x121};

fn id(callsign: &str) -> station::Id {
    station::Id::try_from(callsign).unwrap()
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsuplnk_under_ax25d_takes_a_call_through_the_nodes_callsign_onto_rose() {
    let rsuplnk = env_path("AX25TOOLS_PREFIX").join("sbin/rsuplnk");
    let near = support::Lsockemud::rose_without_association();
    let far = support::far_rose_node(&near);
    let conf = format!(
        "[KZ2X-9* VIA vhf]\ndefault * * * * * * - {} {} -q rose\n",
        support::user(),
        support::preloaded(&near, &rsuplnk)
    );
    let ax25d = support::Ax25d::start(&near, &conf);
    near.lsockemud.says("KZ2X-9 as a digipeater on vhf held at packetd", PATIENCE);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let far_end = runtime.block_on(async {
        let echo = Listener::rose(&far.sessions.url(), "KZ2Y-7", FAR_X121).await;
        let echoed = tokio::spawn(echo.echo());
        let via = ["KZ2X-9", "765432"];
        let mut caller = Caller::call_through_until_answered(&far, "KZ2Y-5", "KZ2Y-7", &via).await;
        caller.send(b"hello over rose\r").await;
        assert_eq!(caller.heard().await, &b"hello over rose\r"[..]);
        drop(caller);
        tokio::time::timeout(PATIENCE, echoed).await.expect("the far circuit closes").unwrap()
    });

    let caller = rose::Station { address: x121(NEAR_X121), ax25: id("KZ2Y-5") };
    assert_eq!(far_end.caller.remote, caller);
    assert_eq!(far_end.heard, [&b"hello over rose\r"[..]]);
    let output = ax25d.stop();
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsdwnlnk_under_ax25d_takes_a_rose_call_out_onto_ax25_through_the_nodes_callsign() {
    let rsdwnlnk = env_path("AX25TOOLS_PREFIX").join("sbin/rsdwnlnk");
    let near = support::Lsockemud::rose_without_association();
    let far = support::far_rose_node(&near);
    let conf = format!(
        "{{* VIA rose}}\ndefault * * * * * * - {} {} vhf KZ2X-9\n",
        support::user(),
        support::preloaded(&near, &rsdwnlnk)
    );
    let ax25d = support::Ax25d::start(&near, &conf);
    near.lsockemud.says("every callsign at 3100123456 held at packetd", PATIENCE);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let far_end = runtime.block_on(async {
        let echo = Listener::ax25(&far.sessions.url(), "KZ2Y-8").await;
        let echoed = tokio::spawn(echo.echo());
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, "KZ2Y-8").await;
        caller.send(b"hello off rose\r").await;
        assert_eq!(caller.heard().await, &b"hello off rose\r"[..]);
        drop(caller);
        tokio::time::timeout(PATIENCE, echoed).await.expect("the far circuit closes").unwrap()
    });

    assert_eq!(far_end.caller.remote, id("KZ2Y-5"));
    let path_back: Vec<station::Id> = ["KZ2X-9", "765432"].map(id).to_vec();
    assert_eq!(&far_end.caller.via[..], &path_back[..]);
    assert_eq!(far_end.heard, [&b"hello off rose\r"[..]]);
    let output = ax25d.stop();
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
}
