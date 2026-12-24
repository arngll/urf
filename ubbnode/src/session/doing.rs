// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::sync::watch;

use urf::retry::Backoff;
use userd_client::sessions::Seat;

const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

pub(super) struct Doing(watch::Sender<&'static str>);

impl Doing {
    pub(super) fn reported_to(seat: Seat) -> Self {
        let (newest, states) = watch::channel("");
        tokio::spawn(report(seat, states));
        Self(newest)
    }

    pub(super) fn now(&self, doing: &'static str) {
        self.0.send_replace(doing);
    }
}

async fn report(seat: Seat, mut newest: watch::Receiver<&'static str>) {
    let what = format!("telling userd what session {} is doing", seat.number());
    let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
    while newest.changed().await.is_ok() {
        backoff
            .until_ok(&what, || {
                let doing = *newest.borrow_and_update();
                seat.doing(doing)
            })
            .await;
        backoff.reset();
    }
}
