// SPDX-License-Identifier: ISC

use urf::station::bus::{Bus, Down, Listener, Member, Node, Speaker, Up};
use urf::tty::Tty;
use urf::types::station;

use super::Leave;
use crate::session::State;

pub(super) enum Then {
    Show(Option<String>),
    Leave(Option<Leave>),
}

pub(super) enum Gone {
    Behind,
    Ended,
}

pub(super) struct Attached {
    speaker: Speaker,
    listener: Listener,
    caller: station::Id,
    label: &'static str,
}

impl Attached {
    pub(super) async fn attach(
        bus: &mut Bus,
        caller: station::Id,
        label: &'static str,
    ) -> Result<Self, urf::station::Error> {
        let (speaker, listener) = bus.attach().await?;
        Ok(Self { speaker, listener, caller, label })
    }

    pub(super) fn caller(&self) -> &station::Id {
        &self.caller
    }

    pub(super) fn mine(&self, member: &Member) -> bool {
        member.node == Node::Here && member.callsign.eq_ignore_ascii_case(&self.caller.to_string())
    }

    pub(super) async fn send(&self, up: &Up) -> Result<(), urf::station::Error> {
        self.speaker.send(up).await
    }

    pub(super) async fn say(&self, up: Up) {
        if let Err(e) = self.speaker.send(&up).await {
            log::info!("{} {}: {e}", self.label, self.caller);
        }
    }

    pub(super) async fn heard(&mut self) -> Result<Down, Gone> {
        match self.listener.next().await {
            Ok(Some(down)) => Ok(down),
            Ok(None) => Err(Gone::Ended),
            Err(e) if e.fell_behind() => Err(Gone::Behind),
            Err(_) => Err(Gone::Ended),
        }
    }
}

pub(super) trait Relay: Send {
    const BEHIND: &'static str;

    fn attached(&mut self) -> &mut Attached;

    async fn typed(&mut self, line: &str) -> Then;

    fn heard(&mut self, down: &Down) -> Option<String>;
}

pub(super) async fn gone(tty: &mut Tty, gone: Gone, behind: &str) -> Option<Leave> {
    if let Gone::Behind = gone {
        let _ = tty.send(behind).await;
    }
    Some(Leave::Back)
}

pub(super) async fn relay<M: Relay>(
    mode: &mut M,
    tty: &mut Tty,
    state: &mut State,
) -> Option<Leave> {
    loop {
        let idle_deadline = state.idle_deadline();
        let shown = tokio::select! {
            line = tty.read_line() => {
                let Ok(line) = line else { return None };
                state.touch();
                match mode.typed(&String::from_utf8_lossy(&line)).await {
                    Then::Show(shown) => shown,
                    Then::Leave(leave) => return leave,
                }
            }
            heard = mode.attached().heard() => match heard {
                Ok(down) => mode.heard(&down),
                Err(left) => return gone(tty, left, M::BEHIND).await,
            },
            () = tokio::time::sleep_until(idle_deadline) => {
                tty.timed_out().await;
                state.touch();
                return Some(Leave::Back);
            }
        };
        if let Some(text) = shown
            && tty.send(&text).await.is_err()
        {
            return None;
        }
    }
}
