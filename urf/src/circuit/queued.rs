// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use bytes::Bytes;

use super::Sender;

#[derive(Default)]
pub struct Queued(VecDeque<Waiting>);

enum Waiting {
    Data(Bytes),
    Reset,
}

impl Queued {
    pub fn push(&mut self, data: Bytes) {
        self.0.push_back(Waiting::Data(data));
    }

    pub fn push_reset(&mut self) {
        self.0.push_back(Waiting::Reset);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub async fn send(&mut self, circuit: &Sender) {
        while let Some(next) = self.0.front() {
            let sent = match next {
                Waiting::Data(data) => circuit.send(data.clone()).await,
                Waiting::Reset => circuit.reset().await,
            };
            if sent.is_err() {
                self.0.clear();
                return;
            }
            self.0.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bytes::Bytes;

    use super::Queued;
    use crate::circuit::{Received, Sender, Sent, pair};

    #[tokio::test(start_paused = true)]
    async fn a_send_given_up_for_want_of_room_goes_on_later_with_nothing_lost_or_repeated() {
        let (ours, mut theirs) = pair(1);
        let mut queued = Queued::default();
        queued.push(Bytes::from_static(b"one"));
        queued.push(Bytes::from_static(b"two"));
        let sender = ours.sender();
        for _ in 0..2 {
            let within = Duration::from_secs(1);
            assert!(tokio::time::timeout(within, queued.send(&sender)).await.is_err());
        }
        assert!(!queued.is_empty());
        let reads = async {
            assert_eq!(theirs.recv().await, Received::Data(Bytes::from_static(b"one")));
            assert_eq!(theirs.recv().await, Received::Data(Bytes::from_static(b"two")));
        };
        tokio::join!(queued.send(&sender), reads);
        assert!(queued.is_empty());
    }

    #[tokio::test]
    async fn a_reset_goes_in_its_place_among_the_data() {
        let (put, mut sent) = tokio::sync::mpsc::channel(3);
        let sender = Sender::new(put, tokio_util::sync::CancellationToken::new());
        let mut queued = Queued::default();
        queued.push(Bytes::from_static(b"one"));
        queued.push_reset();
        queued.push(Bytes::from_static(b"two"));
        queued.send(&sender).await;
        assert!(matches!(sent.recv().await, Some(Sent::Data(data)) if data == "one"));
        assert!(matches!(sent.recv().await, Some(Sent::Reset)));
        assert!(matches!(sent.recv().await, Some(Sent::Data(data)) if data == "two"));
        assert!(queued.is_empty());
    }

    #[tokio::test]
    async fn what_a_closed_circuit_does_not_take_is_dropped() {
        let (ours, theirs) = pair(1);
        let mut queued = Queued::default();
        queued.push(Bytes::from_static(b"one"));
        queued.push(Bytes::from_static(b"two"));
        drop(theirs);
        queued.send(&ours.sender()).await;
        assert!(queued.is_empty());
    }
}
