// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use testkit::process::env_path;
use testkit::write_file;

mod support;
use support::{Ax25d, Caller, Lsockemud};

const KNOWN: &[u8] = b"known contents\n0123456789\n";
const HEADER: &[u8] = b"\r#BIN#26#|31548#$5D81645C#known.txt\r";
const END_OF_THE_TRANSFER: Duration = Duration::from_secs(20);
const MODIFIED: Duration = Duration::from_secs(1_796_128_496);

fn bin(program: &str) -> String {
    env_path("AX25TOOLS_PREFIX").join("bin").join(program).display().to_string()
}

fn on_a_terminal(near: &Lsockemud, program: &str, file: &Path) -> String {
    let command = format!("{} {}", bin(program), file.display());
    let script = format!(
        "export TZ=UTC PATH=/usr/bin:/bin\n\
         exec env --default-signal=CHLD script -q -e -c '{command}' /dev/null\n"
    );
    format!("/bin/sh sh {}", write_file(&near.dir, "terminal.sh", &script).display())
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn bget_on_a_terminal_under_ax25d_sends_its_files_header_and_after_the_answer_its_contents() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let known = near.dir.join("known.txt");
    std::fs::write(&known, KNOWN).unwrap();
    let file = std::fs::File::options().write(true).open(&known).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + MODIFIED).unwrap();
    let ax25d = Ax25d::serving(&near, &on_a_terminal(&near, "bget", &known));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut caller = Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.heard().await, &b"//BIN ON\r"[..]);
        assert_eq!(caller.heard().await, HEADER);
        caller.send(b"#OK#\r").await;
        assert_eq!(caller.heard().await, KNOWN);
        assert_eq!(caller.closed_within(END_OF_THE_TRANSFER).await, b"//BIN OFF\r");
    });
    ax25d.stop();
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn bput_on_a_terminal_under_ax25d_answers_a_header_and_writes_the_file_that_follows() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let received = near.dir.join("received.txt");
    let ax25d = Ax25d::serving(&near, &on_a_terminal(&near, "bput", &received));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut caller = Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.heard().await, &b"//BIN ON\r"[..]);
        caller.send(HEADER).await;
        assert_eq!(caller.heard().await, &b"\r#OK#\r"[..]);
        caller.send(KNOWN).await;
        assert_eq!(caller.closed().await, b"//BIN OFF\r");
    });
    assert_eq!(std::fs::read(&received).unwrap(), KNOWN);
    let modified = std::fs::metadata(&received).unwrap().modified().unwrap();
    assert_eq!(modified.duration_since(std::time::UNIX_EPOCH).unwrap(), MODIFIED);
    ax25d.stop();
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn bget_directly_under_ax25d_finds_no_terminal_on_its_socket_and_exits_without_a_word_to_the_caller()
 {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let ax25d = Ax25d::serving(&near, &format!("{} bget /etc/hostname", bin("bget")));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let caller = Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.closed().await, b"");
    });
    let said = String::from_utf8(ax25d.stop().stderr).unwrap();
    assert_eq!(said.lines().last(), Some("error: cannot work in between two pipes"));
}
