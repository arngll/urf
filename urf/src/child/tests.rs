// SPDX-License-Identifier: ISC

use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use super::*;

const WITHIN: Duration = Duration::from_secs(20);
const UNTIL_KILLED: &str = "while :; do sleep 0.1; done";

async fn shell(script: &str) -> Child {
    let mut child = Command::new("/bin/sh")
        .args(["-c", &format!("{script}\necho up\n{UNTIL_KILLED}")])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut up = String::new();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    output.read_line(&mut up).await.unwrap();
    assert_eq!(up, "up\n");
    child
}

#[tokio::test]
async fn a_process_is_asked_to_stop_and_killed_only_when_it_does_not() {
    let grace = Duration::from_millis(500);
    let mut willing = shell("trap 'exit 7' TERM").await;
    assert_eq!(terminate(&mut willing, WITHIN).await.unwrap().code(), Some(7));
    let mut deaf = shell("trap '' TERM").await;
    assert_eq!(terminate(&mut deaf, grace).await.unwrap().signal(), Some(9));
}

#[tokio::test]
async fn a_process_whose_caller_has_gone_is_asked_to_stop_only_when_it_stays() {
    let mut leaving = Command::new("/bin/sh").args(["-c", "sleep 0.2; exit 3"]).spawn().unwrap();
    assert_eq!(wait_then_terminate(&mut leaving, WITHIN).await.unwrap().code(), Some(3));
    let mut staying = shell("trap 'exit 7' TERM").await;
    assert_eq!(
        wait_then_terminate(&mut staying, Duration::from_millis(500)).await.unwrap().code(),
        Some(7)
    );
}
