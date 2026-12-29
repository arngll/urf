// SPDX-License-Identifier: ISC

use std::future::pending;

use super::*;
use crate::circuit::testing::OnePacketEvery;

const LIMIT: Duration = Duration::from_secs(300);

fn output(outbound: Option<OnePacketEvery>) -> Output {
    Output::of(outbound.map(|outbound| Arc::new(outbound) as Arc<dyn Outbound>))
}

async fn seconds_until_idle(outbound: Option<OnePacketEvery>) -> u64 {
    let began = Instant::now();
    let mut last_activity = began;
    let waited =
        output(outbound).unless_idle(&mut last_activity, IdleLimit::After(LIMIT), pending::<()>());
    assert_eq!(waited.await, Err(Idle(LIMIT)));
    began.elapsed().as_secs()
}

fn a_packet_every(seconds: u64) -> OnePacketEvery {
    OnePacketEvery { interval: Duration::from_secs(seconds), packets: 10, began: Instant::now() }
}

#[tokio::test(start_paused = true)]
async fn a_wait_is_idle_at_its_limit_when_no_output_moves() {
    assert_eq!(seconds_until_idle(None).await, 300);
    assert_eq!(seconds_until_idle(Some(a_packet_every(86_400))).await, 300);
}

#[tokio::test(start_paused = true)]
async fn a_wait_is_idle_for_its_limit_after_the_last_output_has_gone_out() {
    assert_eq!(seconds_until_idle(Some(a_packet_every(60))).await, 900);
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_begins_after_its_limit_has_passed_is_idle_at_once() {
    let mut last_activity = Instant::now();
    tokio::time::sleep(LIMIT).await;
    let began = Instant::now();
    let stuck = output(Some(a_packet_every(86_400)));
    let waited =
        stuck.unless_idle(&mut last_activity, IdleLimit::After(LIMIT), pending::<()>()).await;
    assert_eq!(waited, Err(Idle(LIMIT)));
    assert_eq!(began.elapsed(), Duration::ZERO);
}

async fn a_day() {
    tokio::time::sleep(Duration::from_secs(86_400)).await;
}

#[tokio::test(start_paused = true)]
async fn a_wait_with_no_limit_goes_on_until_what_it_waits_for_is_done() {
    let mut last_activity = Instant::now();
    let waited = output(None).unless_idle(&mut last_activity, IdleLimit::Never, a_day()).await;
    assert_eq!(waited, Ok(()));
    let slow = output(Some(a_packet_every(600)));
    let delivered = slow.delivered(&mut last_activity, IdleLimit::Never).await;
    assert_eq!(delivered, Ok(Delivered::Yes));
}

#[tokio::test(start_paused = true)]
async fn a_limit_longer_than_the_clock_can_count_is_never_reached() {
    let mut last_activity = Instant::now();
    let longest = IdleLimit::After(Duration::MAX);
    let waited = output(None).unless_idle(&mut last_activity, longest, a_day()).await;
    assert_eq!(waited, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn output_that_never_moves_is_not_delivered_when_its_wait_goes_idle() {
    let mut last_activity = Instant::now();
    let stuck = output(Some(a_packet_every(86_400)));
    assert_eq!(
        stuck.delivered(&mut last_activity, IdleLimit::After(LIMIT)).await,
        Err(Idle(LIMIT))
    );
    let slow = output(Some(a_packet_every(60)));
    assert_eq!(slow.delivered(&mut last_activity, IdleLimit::After(LIMIT)).await, Err(Idle(LIMIT)));
    last_activity = Instant::now();
    let slow = output(Some(a_packet_every(60)));
    assert_eq!(
        slow.delivered(&mut last_activity, IdleLimit::After(LIMIT)).await,
        Ok(Delivered::Yes)
    );
}
