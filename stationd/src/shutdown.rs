// SPDX-License-Identifier: ISC

//! Design: [supervision](/docs/stationd/design/supervision.md)

use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use futures_util::future::Shared;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use urf::duration;
use urf::packetd::Protocol;
use urf::station;
use urf::stationd::lookup::Service;
use userd_client::sessions::{Draining, Sessions};

use crate::supervisor::Supervisor;
use crate::ttylink;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Announce,
    TakeNoMore,
    Wait(Duration),
    EndCallers,
    QuiesceMessagesd,
    QuiescePacketd,
    StopPrograms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Done,
    Empty,
    Hurried,
    Skipped,
}

impl Step {
    fn after(self, outcome: Outcome, left: Duration) -> Option<Self> {
        match self {
            Self::Announce if outcome == Outcome::Hurried => Some(Self::EndCallers),
            Self::Announce => Some(Self::TakeNoMore),
            Self::TakeNoMore if outcome == Outcome::Done && !left.is_zero() => {
                Some(Self::Wait(left))
            }
            Self::TakeNoMore | Self::Wait(_) => Some(Self::EndCallers),
            Self::EndCallers => Some(Self::QuiesceMessagesd),
            Self::QuiesceMessagesd => Some(Self::QuiescePacketd),
            Self::QuiescePacketd => Some(Self::StopPrograms),
            Self::StopPrograms => None,
        }
    }
}

fn announcement(station: &station::Id, grace: Duration) -> String {
    if grace.is_zero() {
        return format!("\n*** {station}: the station is shutting down now\n");
    }
    format!("\n*** {station}: the station is shutting down in {}\n", duration::friendly(grace))
}

pub struct Packetd {
    pub protocol: Arc<Protocol>,
    pub started_here: bool,
}

impl Packetd {
    async fn quiesce(&self, answered: Duration) -> Outcome {
        self.protocol.stop_bringing_up();
        if !self.started_here {
            return Outcome::Skipped;
        }
        match self.protocol.quiesce(answered).await {
            Ok(0) => log::info!("packetd has disconnected every circuit and link"),
            Ok(left) => log::warn!("packetd's time to disconnect ended with {left} link(s) up"),
            Err(e) => {
                log::warn!("packetd is stopped without being quiesced: {e}");
                return Outcome::Skipped;
            }
        }
        Outcome::Done
    }
}

pub struct Within {
    pub answered: Duration,
    pub callers: Duration,
    pub messagesd: Duration,
}

impl Default for Within {
    fn default() -> Self {
        Self {
            answered: Duration::from_secs(5),
            callers: Duration::from_secs(15),
            messagesd: Duration::from_secs(10),
        }
    }
}

pub struct Shutdown {
    pub station: station::Id,
    pub grace: Duration,
    pub within: Within,
    pub sessions: Sessions,
    pub forward: messagesd_client::forward::Handle,
    pub messagesd: messagesd_client::Client,
    pub packetd: Option<Packetd>,
    pub ttylink: Option<ttylink::Port>,
    pub arriving: CancellationToken,
}

impl Shutdown {
    pub async fn run(
        self,
        end_callers: impl Future<Output = ()>,
        supervisor: Supervisor,
        hurry: impl Future<Output = ()>,
    ) {
        supervisor.restart_nothing();
        let ends = Instant::now() + self.grace;
        let hurry = hurry.shared();
        let mut end_callers = Some(end_callers);
        let mut supervisor = Some(supervisor);
        let mut draining = None;
        let mut next = Some(Step::Announce);
        while let Some(step) = next {
            let outcome = match step {
                Step::Announce => unless(&hurry, self.announce()).await,
                Step::TakeNoMore => unless(&hurry, self.take_no_more(&mut draining)).await,
                Step::Wait(left) => unless(&hurry, self.wait(draining.take(), left)).await,
                Step::EndCallers => self.end_callers(end_callers.take(), supervisor.as_mut()).await,
                Step::QuiesceMessagesd => self.quiesce_messagesd().await,
                Step::QuiescePacketd => self.quiesce_packetd().await,
                Step::StopPrograms => stop(supervisor.take()).await,
            };
            next = step.after(outcome, ends.saturating_duration_since(Instant::now()));
        }
    }

    async fn announce(&self) -> Outcome {
        let line = announcement(&self.station, self.grace);
        if let Some(ttylink) = &self.ttylink {
            let told = ttylink.tell(&line).await;
            log::info!("{told} TTY-Link conversation(s) told that the station is shutting down");
        }
        let told = answered(self.within.answered, self.sessions.tell_all(&line)).await;
        match told {
            Ok(told) => {
                log::info!("{told} session(s) told that the station is shutting down");
                Outcome::Done
            }
            Err(e) => {
                log::warn!("no session is told that the station is shutting down: userd: {e}");
                Outcome::Skipped
            }
        }
    }

    fn close(&self) {
        self.arriving.cancel();
        if let Some(packetd) = &self.packetd {
            packetd.protocol.stop_listening();
        }
    }

    async fn take_no_more(&self, draining: &mut Option<Draining>) -> Outcome {
        self.close();
        let conversations = match &self.ttylink {
            Some(ttylink) => ttylink.take_no_more().await,
            None => 0,
        };
        let (drained, forwarding) = tokio::join!(
            answered(self.within.answered, self.sessions.drain()),
            answered(self.within.answered, self.forward.stop_forwarding()),
        );
        if let Err(e) = forwarding {
            log::warn!("messagesd may still call partners: {e}");
        }
        let sessions = match drained {
            Ok(begun) if begun.sessions == 0 => Outcome::Empty,
            Ok(begun) => {
                log::info!("waiting for {} session(s) to end", begun.sessions);
                *draining = Some(begun);
                Outcome::Done
            }
            Err(e) => {
                log::warn!("no session is waited for: userd: {e}");
                Outcome::Skipped
            }
        };
        if conversations == 0 {
            return sessions;
        }
        log::info!("waiting for {conversations} TTY-Link conversation(s) to end");
        Outcome::Done
    }

    async fn wait(&self, draining: Option<Draining>, left: Duration) -> Outcome {
        let conversations = async {
            if let Some(ttylink) = &self.ttylink {
                ttylink.last_is_over().await;
            }
        };
        let everyone_has_gone = async { tokio::join!(last_has_gone(draining), conversations) };
        if tokio::time::timeout(left, everyone_has_gone).await.is_ok() {
            log::info!("the last session has ended");
            return Outcome::Empty;
        }
        log::info!("the time to end is up; ending the sessions that are left");
        Outcome::Done
    }

    async fn end_callers(
        &self,
        end_callers: Option<impl Future<Output = ()>>,
        supervisor: Option<&mut Supervisor>,
    ) -> Outcome {
        self.close();
        let Some((end_callers, supervisor)) = end_callers.zip(supervisor) else {
            return Outcome::Skipped;
        };
        let ended = async { tokio::join!(end_callers, supervisor.stop_service(Service::Webd)) };
        if tokio::time::timeout(self.within.callers, ended).await.is_err() {
            log::warn!("some callers' programs and connections have not ended");
            return Outcome::Skipped;
        }
        Outcome::Done
    }

    async fn quiesce_messagesd(&self) -> Outcome {
        match answered(self.within.messagesd, self.messagesd.quiesce()).await {
            Ok(()) => {
                log::info!("messagesd has finished its requests");
                Outcome::Done
            }
            Err(e) => {
                log::warn!("messagesd is stopped without being quiesced: {e}");
                Outcome::Skipped
            }
        }
    }

    async fn quiesce_packetd(&self) -> Outcome {
        match &self.packetd {
            Some(packetd) => packetd.quiesce(self.within.answered).await,
            None => Outcome::Skipped,
        }
    }
}

pub async fn before_it_was_up(packetd: Option<Packetd>, supervisor: Supervisor) {
    supervisor.restart_nothing();
    if let Some(packetd) = packetd {
        packetd.quiesce(Within::default().answered).await;
    }
    supervisor.stop().await;
}

async fn stop(supervisor: Option<Supervisor>) -> Outcome {
    let Some(supervisor) = supervisor else { return Outcome::Skipped };
    supervisor.stop().await;
    Outcome::Done
}

async fn last_has_gone(draining: Option<Draining>) {
    let Some(draining) = draining else { return };
    if let Err(e) = draining.drained().await {
        log::warn!("userd will not say when the last session has ended: {e}");
        std::future::pending::<()>().await;
    }
}

async fn unless(
    hurry: &Shared<impl Future<Output = ()>>,
    step: impl Future<Output = Outcome>,
) -> Outcome {
    tokio::select! {
        biased;
        () = hurry.clone() => {
            log::info!("signaled again; not waiting any longer");
            Outcome::Hurried
        }
        outcome = step => outcome,
    }
}

async fn answered<T, E: Display>(
    within: Duration,
    answer: impl Future<Output = Result<T, E>>,
) -> Result<T, String> {
    match tokio::time::timeout(within, answer).await {
        Ok(answer) => answer.map_err(|e| e.to_string()),
        Err(_) => Err(format!("no answer within {} s", within.as_secs_f64())),
    }
}

#[cfg(test)]
mod station_tests;
#[cfg(test)]
mod tests;
