// SPDX-License-Identifier: ISC

use std::process::Stdio;

use testkit::packetd::{Packetd, Station};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use urf::types::station;

mod support;
use support::{Caller, PATIENCE};

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_listens_through_lsockemud_answers_a_call_the_far_station_places_through_packetd()
{
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let answer = support::compiled(&near.dir, "answer", &[], &[(support::librax25(), "rax25")]);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut program = Command::new(answer)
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

        let mut caller = Caller::call(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.called(), station::Id::try_from("KZ2X-1").unwrap());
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
        assert_eq!(printed, "caller: KZ2Y (72 octets)\nread: hello from the far station\n");
    });
}
