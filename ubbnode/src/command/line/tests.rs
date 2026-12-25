// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;
use urf::circuit::{self, Outbound, Outgoing};

use super::*;
use crate::session::mock_io::MockIo;
use crate::test_util::test_state;

struct Greeter {
    stack: CommandStack,
}

impl Greeter {
    fn new() -> Self {
        Self { stack: CommandStack::new(Vec::new()) }
    }
}

#[async_trait]
impl LineUi for Greeter {
    type Collect = std::convert::Infallible;

    fn stack(&self) -> &CommandStack {
        &self.stack
    }

    async fn greeting(&mut self, _state: &State) -> Option<String> {
        Some("Hello\n".to_owned())
    }

    fn prompt(&self, _state: &State) -> String {
        "> ".to_owned()
    }

    async fn process_line(&mut self, _line: &str, _state: &mut State) -> Vec<Response> {
        Vec::new()
    }

    fn to_collect(&mut self) -> Option<Self::Collect> {
        None
    }

    fn begin(&self, collect: &Self::Collect) -> Vec<Response> {
        match *collect {}
    }

    async fn collected(
        &mut self,
        collect: &mut Self::Collect,
        _line: &str,
        _state: &mut State,
    ) -> Collected {
        match *collect {}
    }

    async fn aside(&mut self, _state: &State) -> Aside {
        std::future::pending().await
    }
}

struct OnePacketEvery {
    interval: Duration,
    packets: u32,
    began: Instant,
}

#[async_trait]
impl Outbound for OnePacketEvery {
    async fn outgoing(&self) -> Result<Outgoing, circuit::Error> {
        let gone = self.began.elapsed().as_secs() / self.interval.as_secs();
        let unsent = self.packets.saturating_sub(u32::try_from(gone).unwrap());
        Ok(Outgoing { sent: 8, accepted: 8, unsent, unacknowledged: 0 })
    }
}

async fn seconds_until_timeout(outbound: Option<Arc<dyn Outbound>>) -> u64 {
    let mut io = MockIo::new();
    let _user = io.feed();
    let mut state = test_state().carried_by(outbound);
    state.idle_timeout = Duration::from_secs(300);
    let began = Instant::now();
    assert_eq!(LineMode::new(Greeter::new()).run(io.tty(), &mut state).await, None);
    assert_eq!(io.take_output().await, ["Hello\n", "> ", "Timeout\n"]);
    began.elapsed().as_secs()
}

#[tokio::test(start_paused = true)]
async fn a_session_is_idle_for_its_limit_after_the_last_of_its_output_is_acknowledged() {
    let slow =
        OnePacketEvery { interval: Duration::from_secs(60), packets: 10, began: Instant::now() };
    assert_eq!(seconds_until_timeout(Some(Arc::new(slow))).await, 900);
}

#[tokio::test(start_paused = true)]
async fn output_that_does_not_move_does_not_keep_a_session_from_going_idle() {
    let stuck = OnePacketEvery {
        interval: Duration::from_secs(86_400),
        packets: 10,
        began: Instant::now(),
    };
    assert_eq!(seconds_until_timeout(Some(Arc::new(stuck))).await, 300);
}

#[tokio::test(start_paused = true)]
async fn a_session_with_no_circuit_of_its_own_goes_idle_at_its_limit() {
    assert_eq!(seconds_until_timeout(None).await, 300);
}
