// SPDX-License-Identifier: ISC

use std::os::unix::process::ExitStatusExt as _;

use tokio::io::{AsyncWriteExt, DuplexStream};
use urf::circuit::testing::OnePacketEvery;
use urf::circuit::{Circuit, Close, Received, pair, pump};

use super::*;

const SIGTERM: i32 = 15;
const LIMIT: Duration = Duration::from_secs(200);

struct Called {
    caller: Caller,
    program: DuplexStream,
    far: Circuit,
    over: CancellationToken,
}

fn called(capacity: usize, outbound: OnePacketEvery, idle_limit: IdleLimit) -> Called {
    let (ours, far) = pair(capacity);
    let (near, program) = tokio::io::duplex(1024);
    let over = CancellationToken::new();
    let caller = Caller {
        sender: ours.sender(),
        outbound: Some(Arc::new(outbound)),
        pumped: pump(ours, near),
        over: over.clone(),
        idle_limit,
    };
    Called { caller, program, far, over }
}

fn packets(packets: u32, seconds: u64) -> OnePacketEvery {
    OnePacketEvery { interval: Duration::from_secs(seconds), packets, began: Instant::now() }
}

async fn heard(far: &mut Circuit) -> Vec<u8> {
    let mut heard = Vec::new();
    while let Received::Data(data) = far.recv().await {
        heard.extend_from_slice(&data);
    }
    heard
}

async fn within_an_hour<T>(running: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3600), running).await.expect("term hangs up")
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_takes_nothing_after_the_program_has_exited_is_aborted_at_the_limit() {
    let Called { caller, mut program, mut far, over } =
        called(1, packets(10, 86_400), IdleLimit::After(LIMIT));
    for line in [b"one\n", b"two\n", b"six\n"] {
        program.write_all(line).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    drop(program);
    let exited = Instant::now();
    let ending = tokio::spawn(async move {
        tokio::time::sleep(LIMIT + Duration::from_secs(1)).await;
        let received = far.recv().await;
        over.cancel();
        received
    });
    assert_eq!(within_an_hour(caller.hang_up()).await, Err(Idle(LIMIT)));
    assert_eq!(exited.elapsed().as_secs(), 201);
    assert_eq!(ending.await.unwrap(), Received::Closed(Close::normal()));
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_takes_nothing_for_a_while_is_waited_for_at_a_station_with_no_limit() {
    let Called { caller, mut program, mut far, over } =
        called(1, packets(10, 86_400), IdleLimit::Never);
    for line in [b"one\n", b"two\n", b"six\n"] {
        program.write_all(line).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    drop(program);
    let exited = Instant::now();
    let ending = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3000)).await;
        let heard = heard(&mut far).await;
        over.cancel();
        heard
    });
    assert_eq!(within_an_hour(caller.hang_up()).await, Ok(()));
    assert_eq!(exited.elapsed().as_secs(), 3000);
    assert_eq!(ending.await.unwrap(), b"one\ntwo\nsix\n");
}

#[tokio::test(start_paused = true)]
async fn a_caller_who_takes_everything_slowly_is_disconnected_once_they_have_it() {
    let Called { caller, mut program, mut far, over } =
        called(4, packets(10, 60), IdleLimit::After(LIMIT));
    program.write_all(b"73\n").await.unwrap();
    drop(program);
    let exited = Instant::now();
    let ending = tokio::spawn(async move {
        let heard = heard(&mut far).await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        over.cancel();
        heard
    });
    assert_eq!(within_an_hour(caller.hang_up()).await, Ok(()));
    assert_eq!(exited.elapsed().as_secs(), 600);
    assert_eq!(ending.await.unwrap(), b"73\n");
}

#[tokio::test(start_paused = true)]
async fn what_a_process_left_behind_goes_on_writing_is_sent_past_the_limit_to_a_caller_who_takes_it()
 {
    let Called { caller, mut program, mut far, over } =
        called(4, packets(0, 60), IdleLimit::After(LIMIT));
    tokio::spawn(async move {
        for _ in 0..100 {
            program.write_all(b".").await.unwrap();
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
    });
    let ending = tokio::spawn(async move {
        let heard = heard(&mut far).await;
        over.cancel();
        heard
    });
    assert_eq!(within_an_hour(caller.hang_up()).await, Ok(()));
    assert_eq!(ending.await.unwrap(), vec![b'.'; 100]);
}

#[tokio::test(start_paused = true)]
async fn a_program_that_goes_on_after_its_input_has_ended_is_terminated_though_the_circuit_is_not_clear()
 {
    let Called { caller, program: _program, far, over } =
        called(4, packets(0, 60), IdleLimit::After(LIMIT));
    let mut child = Command::new("sleep").arg("600").kill_on_drop(true).spawn().unwrap();
    drop(far);
    tokio::spawn(async {
        tokio::time::sleep(GRACE).await;
        tokio::time::resume();
    });
    within_an_hour(caller.until_exit(&mut child)).await.unwrap();
    assert_eq!(child.wait().await.unwrap().signal(), Some(SIGTERM));
    assert!(!over.is_cancelled());
}
