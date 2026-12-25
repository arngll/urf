// SPDX-License-Identifier: ISC

use tokio::sync::watch;

use urf::retry::Backoff;
use userd_client::sessions::{FIRST_WAIT, LONGEST_WAIT, Lines, Seat};

pub(super) struct Doing(watch::Sender<Report>);

#[derive(Clone, Copy)]
struct Report {
    doing: &'static str,
    lines: Lines,
}

impl Doing {
    pub(super) fn reported_to(seat: Seat) -> Self {
        let (newest, states) = watch::channel(Report { doing: "", lines: Lines::Shown });
        tokio::spawn(report(seat, states));
        Self(newest)
    }

    pub(super) fn now(&self, doing: &'static str, lines: Lines) {
        self.0.send_replace(Report { doing, lines });
    }
}

async fn report(seat: Seat, mut newest: watch::Receiver<Report>) {
    let what = format!("telling userd what session {} is doing", seat.number());
    let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
    while newest.changed().await.is_ok() {
        backoff
            .until_ok(&what, || {
                let Report { doing, lines } = *newest.borrow_and_update();
                seat.doing(doing, lines)
            })
            .await;
        backoff.reset();
    }
}
