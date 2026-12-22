// SPDX-License-Identifier: ISC

use std::process::Output;
use std::time::{Duration, Instant};

use testkit::process::env_path;
use tokio::time::timeout;

mod support;

const ALARM: Duration = Duration::from_secs(30);
const LATE: Duration = Duration::from_secs(40);

fn called_until_the_alarm(near: &support::Lsockemud, program: &str, arguments: &[&str]) -> Output {
    let program = env_path("AX25TOOLS_PREFIX").join("sbin").join(program);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let started = Instant::now();
    let output = runtime.block_on(async {
        let run = tokio::process::Command::new(program)
            .args(arguments)
            .env("LD_PRELOAD", support::librax25().join("librax25.so"))
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .kill_on_drop(true)
            .output();
        timeout(LATE, run).await.expect("the program exits at its alarm").unwrap()
    });
    let elapsed = started.elapsed();
    assert!((ALARM..LATE).contains(&elapsed), "the program exited after {elapsed:?}");
    output
}

fn assert_refused_at_the_alarm(output: &Output, printed: &str) {
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(String::from_utf8_lossy(&output.stdout), printed);
    assert_eq!(output.status.code(), Some(1), "{}", output.status);
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn ax25_call_to_a_station_that_never_answers_gives_up_at_its_alarm_with_einprogress() {
    let near = support::Lsockemud::calling_past_the_alarm();
    let output = called_until_the_alarm(&near, "ax25_call", &["vhf", "KZ2X-7", "N0NE-1"]);
    assert_refused_at_the_alarm(
        &output,
        "Connecting to N0NE-1 ...\rERROR: cannot connect to AX.25 callsign, Operation now in \
         progress\r",
    );
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn netrom_call_to_a_node_that_never_answers_gives_up_at_its_alarm_with_ealready() {
    let near = support::Lsockemud::node_calling_past_the_alarm("N0DE-1");
    let output = called_until_the_alarm(&near, "netrom_call", &["netrom", "KZ2X-7", "N0DE-1"]);
    assert_refused_at_the_alarm(
        &output,
        "Connecting to N0DE-1 ...\rERROR: cannot connect to NET/ROM node, Operation already in \
         progress\r",
    );
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rose_call_to_an_address_that_never_answers_gives_up_at_its_alarm_with_ealready() {
    let near = support::Lsockemud::rose_calling_past_the_alarm();
    let arguments = ["rose", "KZ2X-7", "N0NE-1", support::FAR_X121];
    let output = called_until_the_alarm(&near, "rose_call", &arguments);
    assert_refused_at_the_alarm(
        &output,
        "Connecting to N0NE-1 @ 3100765432 ...\rERROR: cannot connect to Rose address, Operation \
         already in progress\r",
    );
}
