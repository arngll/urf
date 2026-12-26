// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::response::Response;
use hyper::body::{Body, Buf, Bytes, Frame, SizeHint};
use hyper::rt::Executor;
use tokio::sync::watch;
use tokio::time::timeout;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) to_ask: Duration,
    pub(super) to_read: Duration,
}

#[derive(Default)]
struct Counts {
    working: usize,
    unsent: usize,
}

impl Counts {
    fn limit(&self, limits: Limits) -> Option<Duration> {
        if self.working > 0 {
            None
        } else if self.unsent > 0 {
            Some(limits.to_read)
        } else {
            Some(limits.to_ask)
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct InFlight(watch::Sender<Counts>);

impl InFlight {
    pub(super) fn counted(&self, response: Response) -> axum::http::Response<Answer> {
        response.map(|body| Answer { body, in_flight: self.clone(), waiting: None })
    }

    pub(super) async fn browser_is_late(&self, limits: Limits) {
        let mut counts = self.0.subscribe();
        loop {
            let limit = counts.borrow_and_update().limit(limits);
            let moved = counts.changed();
            match limit {
                Some(limit) => {
                    if timeout(limit, moved).await.is_err() {
                        return;
                    }
                }
                None => {
                    let _ = moved.await;
                }
            }
        }
    }

    fn work(&self) -> Working {
        self.0.send_modify(|counts| counts.working += 1);
        Working(self.clone())
    }

    fn wait_for_browser(&self) -> Waiting {
        self.0.send_modify(|counts| counts.working -= 1);
        Waiting(self.clone())
    }

    fn unsent(&self, data: Bytes) -> Unsent {
        self.0.send_modify(|counts| counts.unsent += data.len());
        Unsent { data, in_flight: self.clone() }
    }

    fn sent(&self, octets: usize) {
        self.0.send_if_modified(|counts| {
            counts.unsent -= octets;
            octets > 0
        });
    }
}

impl<F> Executor<F> for InFlight
where
    F: Future<Output: Send> + Send + 'static,
{
    fn execute(&self, future: F) {
        let working = self.work();
        tokio::spawn(async move {
            let _working = working;
            future.await
        });
    }
}

struct Working(InFlight);

impl Drop for Working {
    fn drop(&mut self) {
        self.0.0.send_modify(|counts| counts.working -= 1);
    }
}

struct Waiting(InFlight);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.0.send_modify(|counts| counts.working += 1);
    }
}

pub(super) struct Answer {
    body: axum::body::Body,
    in_flight: InFlight,
    waiting: Option<Waiting>,
}

impl Body for Answer {
    type Data = Unsent;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Unsent>, axum::Error>>> {
        self.waiting = None;
        let frame = ready!(Pin::new(&mut self.body).poll_frame(cx));
        self.waiting = Some(self.in_flight.wait_for_browser());
        Poll::Ready(frame.map(|frame| Ok(frame?.map_data(|data| self.in_flight.unsent(data)))))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

pub(super) struct Unsent {
    data: Bytes,
    in_flight: InFlight,
}

impl Buf for Unsent {
    fn remaining(&self) -> usize {
        self.data.remaining()
    }

    fn chunk(&self) -> &[u8] {
        self.data.chunk()
    }

    fn advance(&mut self, octets: usize) {
        self.data.advance(octets);
        self.in_flight.sent(octets);
    }
}

impl Drop for Unsent {
    fn drop(&mut self) {
        self.in_flight.sent(self.data.len());
    }
}
