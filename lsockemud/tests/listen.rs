// SPDX-License-Identifier: ISC

use std::process::Stdio;

use testkit::packetd::{Packetd, Station};
use testkit::process::env_path;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStdout, Command};
use tokio::time::timeout;

mod support;
use support::PATIENCE;

enum Line {
    Printed(&'static str),
    UnlessPiggybacked(&'static str),
}

const DISC: &str = "vhf: fm KZ2X-1 to KZ2Y ctl DISC+ \n";

const EXCHANGE: [Line; 12] = [
    Line::Printed(
        "vhf: fm KZ2X-1 to KZ2Y ctl XID+ FI=0x82 GI=0x80 GL=27 PI=2 PL=2 PV=0x2100 OPT=0x86a822 \
         REJ mod128 N1rx=2048 kRx=2 T1=3000ms Retries=10\n",
    ),
    Line::Printed(
        "vhf: fm KZ2Y to KZ2X-1 ctl XID- FI=0x82 GI=0x80 GL=27 PI=2 PL=2 PV=0x2100 OPT=0x84a822 \
         REJ mod128 N1rx=2048 kRx=2 T1=3000ms Retries=10\n",
    ),
    Line::Printed("vhf: fm KZ2X-1 to KZ2Y ctl SABME+ \n"),
    Line::Printed("vhf: fm KZ2Y to KZ2X-1 ctl UA- \n"),
    Line::Printed("vhf: fm KZ2X-1 to KZ2Y ctl I00^ pid=0 len 17 \n"),
    Line::Printed("0000  .hello from call.\n"),
    Line::UnlessPiggybacked("vhf: fm KZ2Y to KZ2X-1 ctl RR0v \n"),
    Line::Printed("vhf: fm KZ2Y to KZ2X-1 ctl I00^ pid=2 len 17 \n"),
    Line::Printed("0000  .hello from call.\n"),
    Line::UnlessPiggybacked("vhf: fm KZ2X-1 to KZ2Y ctl RR0v \n"),
    Line::Printed(DISC),
    Line::Printed("vhf: fm KZ2Y to KZ2X-1 ctl UA- \n"),
];

#[test]
#[ignore = "builds libax25 and listen: tools/interop.sh"]
fn listen_shows_the_frames_of_a_call_placed_through_lsockemud_and_packetd() {
    let ax25_apps = env_path("AX25APPS_PREFIX");
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let librax25 = support::librax25();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut listen = Command::new(ax25_apps.join("bin/listen"))
            .args(["-a", "-t"])
            .env("LD_PRELOAD", librax25.join("librax25.so"))
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("listen starts");
        let mut output = BufReader::new(listen.stdout.take().unwrap());
        near.lsockemud.says("monitoring packetd", PATIENCE);

        let conversation = support::converse(&near, &far).await;
        assert!(conversation.status.success(), "{}: {}", conversation.status, conversation.stderr);
        let printed = printed_through_the_disconnect(&mut output).await;

        listen.start_kill().unwrap();
        let listened = timeout(PATIENCE, listen.wait_with_output()).await.expect("listen ends");
        assert_eq!(String::from_utf8(listened.unwrap().stderr).unwrap(), "");
        assert_eq!(printed, as_printed(&printed));
    });
}

async fn printed_through_the_disconnect(output: &mut BufReader<ChildStdout>) -> Vec<String> {
    let mut printed = Vec::new();
    loop {
        let line = next_line(output).await;
        let disconnecting = line == DISC;
        printed.push(line);
        if disconnecting {
            printed.push(next_line(output).await);
            return printed;
        }
    }
}

async fn next_line(output: &mut BufReader<ChildStdout>) -> String {
    let mut line = String::new();
    let read = timeout(PATIENCE, output.read_line(&mut line))
        .await
        .expect("listen prints the next frame")
        .unwrap();
    assert_ne!(read, 0, "listen ended its output");
    line
}

fn as_printed(printed: &[String]) -> Vec<&'static str> {
    let mut printed = printed.iter().map(String::as_str).peekable();
    EXCHANGE
        .iter()
        .filter_map(|line| match line {
            Line::Printed(text) => {
                printed.next();
                Some(*text)
            }
            Line::UnlessPiggybacked(text) => printed.next_if_eq(text).map(|_| *text),
        })
        .collect()
}
