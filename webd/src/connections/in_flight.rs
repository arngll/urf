// SPDX-License-Identifier: ISC

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::response::Response;
use http_body_util::BodyExt;
use hyper::rt::Executor;
use tokio::sync::watch;
use tokio::time::timeout;

#[derive(Clone, Default)]
pub(super) struct InFlight(watch::Sender<usize>);

impl InFlight {
    fn hold(&self) -> Hold {
        self.0.send_modify(|holds| *holds += 1);
        Hold(self.0.clone())
    }

    pub(super) fn until_written(&self, response: Response) -> Response {
        let in_flight = self.clone();
        response.map(|body| {
            Body::new(body.map_frame(move |frame| {
                frame
                    .map_data(|data| Bytes::from_owner(Unwritten { data, _hold: in_flight.hold() }))
            }))
        })
    }

    pub(super) async fn none_for(&self, limit: Duration) {
        let mut holds = self.0.subscribe();
        loop {
            let unchanged = timeout(limit, holds.changed()).await.is_err();
            if unchanged && *holds.borrow() == 0 {
                return;
            }
        }
    }
}

impl<F> Executor<F> for InFlight
where
    F: Future<Output: Send> + Send + 'static,
{
    fn execute(&self, future: F) {
        let hold = self.hold();
        tokio::spawn(async move {
            let _hold = hold;
            future.await
        });
    }
}

struct Hold(watch::Sender<usize>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.send_modify(|holds| *holds -= 1);
    }
}

struct Unwritten {
    data: Bytes,
    _hold: Hold,
}

impl AsRef<[u8]> for Unwritten {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}
