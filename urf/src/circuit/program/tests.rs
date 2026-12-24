// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use tokio::process::Command;

use super::*;
use crate::circuit::pair;
use crate::types::circuit::{Close, Received, Size, Terminal};

const WITHIN: Duration = Duration::from_secs(20);

async fn run(attachment: Attachment, script: &str, typed: &'static [u8]) -> Vec<u8> {
    let (near, mut far) = pair(4);
    let mut child = {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        attachment.program.attach(&mut command).unwrap();
        command.spawn().unwrap()
    };
    let pumped = attachment.ours.pump(near);
    far.send(Bytes::from_static(typed)).await.unwrap();
    let hearing = async {
        let mut heard = Vec::new();
        loop {
            match far.recv().await {
                Ok(Received::Data(data)) => heard.extend_from_slice(&data),
                closed => {
                    assert_eq!(closed, Ok(Received::Closed(Close::normal())));
                    return heard;
                }
            }
        }
    };
    let heard = tokio::time::timeout(WITHIN, hearing).await.unwrap();
    assert!(child.wait().await.unwrap().success());
    pumped.done.await.unwrap();
    heard
}

#[tokio::test]
async fn a_program_on_a_terminal_leads_a_session_that_the_terminal_controls() {
    let settings = pty::Settings { signals: true, echo: false };
    let attachment = Attachment::terminal(settings).unwrap();
    let script = "test -t 0 && test -t 1 && test -t 2 && read line && echo \"$line\" > /dev/tty";
    assert_eq!(run(attachment, script, b"KZ2X\r").await, b"KZ2X\r\n");
}

#[tokio::test]
async fn a_program_on_a_terminal_sees_the_size_it_starts_with_and_each_change_of_it() {
    let settings = pty::Settings { signals: true, echo: false };
    let attachment = Attachment::terminal(settings).unwrap();
    attachment.ours.resize(Size { columns: 80, rows: 24 }).unwrap();
    let (near, mut far) = pair(4);
    let mut command = Command::new("/bin/sh");
    let script = "trap 'stty size; exit 0' WINCH; stty size; while :; do sleep 0.1; done";
    command.args(["-c", script]);
    attachment.program.attach(&mut command).unwrap();
    let mut child = command.spawn().unwrap();
    drop(command);
    let _pumped = attachment.ours.pump(near);
    hears(&mut far, b"24 80\r\n").await;
    let larger = Terminal::Size(Size { columns: 132, rows: 43 });
    far.sender().set_terminal(larger).await.unwrap();
    hears(&mut far, b"43 132\r\n").await;
    assert!(child.wait().await.unwrap().success());
}

async fn hears(far: &mut Circuit, expected: &[u8]) {
    let mut heard = Vec::new();
    while heard.len() < expected.len() {
        match tokio::time::timeout(WITHIN, far.recv()).await.unwrap() {
            Ok(Received::Data(data)) => heard.extend_from_slice(&data),
            other => panic!("{other:?} after {heard:?}"),
        }
    }
    assert_eq!(heard, expected);
}

#[tokio::test]
async fn a_program_on_a_socket_reads_and_writes_the_bytes_as_they_are() {
    let attachment = Attachment::socket().unwrap();
    let script = "test -t 0 || head -c 6";
    assert_eq!(run(attachment, script, b"\x00\r\n\xff\x03\r").await, b"\x00\r\n\xff\x03\r");
}
