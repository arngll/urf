// SPDX-License-Identifier: ISC

use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use urf::types::netrom::Alias;
use urf::types::station;
use urf::wire::netrom::{Address, Called};

mod support;
use support::{Caller, Listener, PATIENCE};

fn id(callsign: &str) -> station::Id {
    station::Id::try_from(callsign).unwrap()
}

#[test]
#[ignore = "builds libax25 and call: tools/interop.sh"]
fn call_connects_over_netrom_through_lsockemud_to_the_far_node_by_its_callsign_and_exchanges_text()
{
    called_over_netrom("KZ2Y-0");
}

#[test]
#[ignore = "builds libax25 and call: tools/interop.sh"]
fn call_connects_over_netrom_through_lsockemud_to_the_far_node_by_its_alias_and_exchanges_text() {
    called_over_netrom("KZYNOD");
}

fn called_over_netrom(called: &str) {
    let near = support::Lsockemud::node();
    let far = support::far_node(&near);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let conversation = runtime.block_on(async {
        let echo = Listener::netrom(&far.sessions.url(), "KZ2Y", Some("KZYNOD")).await;
        let _near_node = Listener::netrom(&near.packetd.sessions.url(), "KZ2X", None).await;
        support::learned(&near.packetd, "KZ2Y").await;
        support::learned(&far, "KZ2X").await;
        support::converse_over_netrom(&near, echo, called).await
    });
    assert_eq!(conversation.echoed, "hello from call\n");
    assert!(conversation.status.success(), "{}: {}", conversation.status, conversation.stderr);
    assert_eq!(conversation.rest, "");
    assert_eq!(conversation.stderr, "");
    assert_eq!(conversation.far.caller, Address { node: id("KZ2X"), user: id("KZ2X-2") });
    assert_eq!(conversation.far.heard, [&b"hello from call\r"[..]]);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_listens_on_nr0_answers_a_netrom_call_the_far_station_places_to_its_address() {
    answered_over_netrom(Called::Node(id("KZ2X-2")));
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_listens_on_nr0_answers_a_netrom_call_the_far_station_places_to_its_alias() {
    answered_over_netrom(Called::Alias(Alias::new("KZNODE").unwrap()));
}

fn answered_over_netrom(called: Called) {
    let near = support::Lsockemud::node();
    let far = support::far_node(&near);
    let answer = support::compiled(&near.dir, "answer", &[], &[(support::librax25(), "rax25")]);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let _near_node = Listener::netrom(&near.packetd.sessions.url(), "KZ2X", None).await;
        let _far_node = Listener::netrom(&far.sessions.url(), "KZ2Y", None).await;
        let mut program = Command::new(answer)
            .arg("netrom")
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("the program starts");
        let mut stdout = BufReader::new(program.stdout.take().unwrap());
        let mut listening = String::new();
        timeout(PATIENCE, stdout.read_line(&mut listening))
            .await
            .expect("the program listens")
            .unwrap();
        assert_eq!(listening, "listening\n");
        support::learned(&far, "KZ2X-2").await;
        support::learned(&near.packetd, "KZ2Y").await;

        let mut caller = Caller::netrom(&far, "KZ2Y-5", called).await;
        assert_eq!(caller.called(), Address { node: id("KZ2X-2"), user: id("KZ2X-2") });
        assert_eq!(caller.heard().await, &b"hello from the near station\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.closed().await, b"");

        let mut printed = String::new();
        timeout(PATIENCE, stdout.read_to_string(&mut printed))
            .await
            .expect("the program closes its output")
            .unwrap();
        let output = timeout(PATIENCE, program.wait_with_output())
            .await
            .expect("the program exits")
            .unwrap();
        assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
        assert!(output.status.success(), "{}", output.status);
        assert_eq!(
            printed,
            "caller: KZ2Y-5 via KZ2Y (72 octets)\nread: hello from the far station\n"
        );
    });
}
