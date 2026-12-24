// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::discipline::Discipline;
use urf::retry::Backoff;
use userd_client::sessions::{Error, Number, Opened, Opening, Seat, Sessions, Told};

const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

pub(super) struct Listing {
    sessions: Sessions,
    opening: Opening,
    seat: Seat,
    told: Told,
}

impl Listing {
    pub(super) async fn open(sessions: &Sessions, opening: Opening) -> Result<Self, Error> {
        let Opened { seat, told } = sessions.open(&opening).await?;
        let opening = Opening { number: Some(seat.number()), ..opening };
        Ok(Self { sessions: sessions.clone(), opening, seat, told })
    }

    pub(super) fn number(&self) -> Number {
        self.seat.number()
    }

    pub(super) async fn started(
        self,
        pid: u32,
        terminal: Option<Discipline>,
        ended: CancellationToken,
    ) -> Seat {
        let Self { sessions, opening, seat, told } = self;
        if let Err(e) = seat.started(pid).await {
            log::warn!("session {}: {e}", seat.number());
        }
        let opening = Opening { pid: Some(pid), ..opening };
        let held = hold(sessions, seat.number(), opening, told, terminal);
        tokio::spawn(ended.run_until_cancelled_owned(held));
        seat
    }

    pub(super) async fn abandon(self) {
        hang_up(&self.seat).await;
    }
}

pub(super) async fn hang_up(seat: &Seat) {
    if let Err(e) = seat.hang_up().await {
        log::debug!("session {} was gone when it hung up: {e}", seat.number());
    }
}

async fn hold(
    sessions: Sessions,
    number: Number,
    opening: Opening,
    mut told: Told,
    terminal: Option<Discipline>,
) {
    let what = format!("opening session {number} in userd again");
    loop {
        show(&mut told, terminal.as_ref()).await;
        let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
        let again = backoff.until_ok(&what, || async {
            match sessions.open(&opening).await {
                Ok(opened) => Ok(Some(opened)),
                Err(Error::ShuttingDown) => Ok(None),
                Err(e) => Err(e),
            }
        });
        let Some(opened) = again.await else { return };
        told = opened.told;
    }
}

async fn show(told: &mut Told, terminal: Option<&Discipline>) {
    loop {
        match told.next().await {
            Ok(Some(text)) => {
                if let Some(terminal) = terminal
                    && !terminal.tell(&text).await
                {
                    log::debug!("a session was told something after its terminal had gone");
                }
            }
            Ok(None) => return,
            Err(e) => {
                log::warn!("{e}");
                return;
            }
        }
    }
}
