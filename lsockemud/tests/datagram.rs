// SPDX-License-Identifier: ISC

use std::process::Stdio;

use testkit::packetd::{Packetd, Station};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;

mod support;
use support::{PATIENCE, Unconnected};

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_sends_a_ui_frame_the_far_station_receives_and_reads_the_one_the_far_station_sends() {
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let program = support::compiled(&near.dir, "datagram", &[], &[(support::librax25(), "rax25")]);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut kz2y = Unconnected::bind(&far, "KZ2Y").await;
        let mut program = Command::new(program)
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("the program starts");
        let mut stdout = BufReader::new(program.stdout.take().unwrap());
        let mut sent = String::new();
        timeout(PATIENCE, stdout.read_line(&mut sent)).await.expect("the program sends").unwrap();
        assert_eq!(sent, "sent\n");

        let heard = kz2y.received().await;
        assert_eq!(heard, support::ui("KZ2X-1", "KZ2Y", b"hello from the near station\r", &heard));
        kz2y.send("KZ2Y", "KZ2X-1", b"hello from the far station\r").await;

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
        assert_eq!(printed, "from: KZ2Y (72 octets)\npid: f0\nread: hello from the far station\n");
    });
}
