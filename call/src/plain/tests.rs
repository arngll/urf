// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::ax25::wire::Ended;
use urf::packet::calls::Cause;
use urf::packet::double::example::ax25_established;
use urf::packet::double::{Double, Recorder, serve_at};

use super::*;
use crate::circuit::Asked;

const WAIT: Duration = Duration::from_secs(10);

fn w1aw() -> Called {
    let port = Some("vhf".parse().unwrap());
    Called::Ax25 { port, dst: "W1AW-5".parse().unwrap(), via: Vec::new() }
}

async fn placed(double: Double) -> Call {
    let server = serve_at(double).await;
    Call::place(Asked { server, from: "KZ2X-7".parse().unwrap(), called: w1aw() })
}

async fn written(recorder: &Recorder, lines: usize) -> Vec<Bytes> {
    let enough = async {
        while recorder.written(0).len() < lines {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(WAIT, enough).await.expect("written in time");
    recorder.written(0)
}

async fn ran(call: Call, input: &'static [u8]) -> (bool, Vec<u8>, String) {
    let (mut out, mut said) = (Vec::new(), Vec::new());
    let called = w1aw();
    let ran = run(call, &called, input, &mut out, &mut said, None);
    let normal = tokio::time::timeout(WAIT, ran).await.expect("over in time").unwrap();
    (normal, out, String::from_utf8(said).unwrap())
}

#[tokio::test]
async fn lines_are_sent_as_they_are_read_and_what_arrives_is_written_out_unchanged() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(Some(ax25_established()));
    let call = placed(double).await;
    let far_end = async {
        assert_eq!(written(&recorder, 3).await, ["lm\r", "~.\r", "/ex\r"]);
        recorder.send_on(0, Bytes::from_static(b"\x07Nothing\xff\r"));
        recorder.ends(0, Cause::Protocol(Ended::Disconnected));
    };
    let (ran, ()) = tokio::join!(ran(call, b"lm\n~.\r\n/ex"), far_end);
    let said = "connected to W1AW-5 on vhf over AX.25\n\nthe call ended: disconnected\n";
    assert_eq!(ran, (true, b"\x07Nothing\xff\r".to_vec(), said.to_owned()));
}

#[tokio::test]
async fn a_call_that_is_lost_is_not_a_success() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(Some(ax25_established()));
    let call = placed(double).await;
    let far_end = async {
        written(&recorder, 1).await;
        recorder.ends(0, Cause::Protocol(Ended::TimedOut));
    };
    let (ran, ()) = tokio::join!(ran(call, b"lm\n"), far_end);
    let said = "connected to W1AW-5 on vhf over AX.25\n\nthe call ended: timed out\n";
    assert_eq!(ran, (false, Vec::new(), said.to_owned()));
}

#[tokio::test]
async fn a_call_that_is_refused_says_why() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(None);
    let ran = ran(placed(double).await, b"lm\n").await;
    assert_eq!(ran, (false, Vec::new(), "call failed: busy\n".to_owned()));
}

#[test]
fn a_call_is_idle_when_nothing_has_passed_either_way_for_the_whole_time() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let counts = |sent, received| Counts { sent, received, resent: 0 };
    let mut idle = Idle::new(Duration::from_secs(30), start);
    assert!(!idle.is_over(counts(0, 0), after(29)));
    assert!(!idle.is_over(counts(4, 0), after(30)));
    assert!(!idle.is_over(counts(4, 9), after(59)));
    assert!(!idle.is_over(Counts { resent: 3, ..counts(4, 9) }, after(88)));
    assert!(idle.is_over(counts(4, 9), after(89)));
    assert!(!idle.is_over(counts(4, 9), after(118)));
    assert!(idle.is_over(counts(4, 9), after(119)));
}

#[tokio::test]
async fn an_idle_call_is_disconnected_and_aborted_if_that_does_not_end_it() {
    let (double, recorder) = Double::recording();
    recorder.circuits_as(Some(ax25_established()));
    recorder.hold_closes();
    let mut call = placed(double).await;
    while !matches!(call.event().await, Some(Event::Connected { .. })) {}
    let start = Instant::now();
    let mut idle = Idle::new(Duration::from_secs(30), start);
    let mut said = Vec::new();
    let nothing = Counts::default();
    idle.counted(nothing, start + Duration::from_secs(30), &call, &mut said).unwrap();
    let asked = async {
        while recorder.disconnects(0) == 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(WAIT, asked).await.expect("disconnected in time");
    assert_eq!(recorder.aborts(0), 0);
    idle.counted(nothing, start + Duration::from_secs(60), &call, &mut said).unwrap();
    let asked = async {
        while recorder.aborts(0) == 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(WAIT, asked).await.expect("aborted in time");
    assert_eq!(String::from_utf8(said).unwrap(), "\nnothing has passed for 30s\n");
}
