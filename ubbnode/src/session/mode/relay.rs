// SPDX-License-Identifier: ISC

use urf::station::bus::{Bus, Down, Listener, Member, Node, Speaker, Up};
use urf::tty::Tty;
use urf::types::station;

use super::{Kind, Leave, unavailable};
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
    bus: Bus,
    link: Option<Link>,
    left: bool,
    caller: station::Id,
    kind: Kind,
}

struct Link {
    speaker: Speaker,
    listener: Listener,
}

impl Attached {
    pub(super) async fn join(
        bus: Bus,
        caller: station::Id,
        kind: Kind,
        join: &Up,
    ) -> Result<Self, urf::station::Error> {
        let mut attached = Self { bus, link: None, left: false, caller, kind };
        attached.rejoin(join).await?;
        Ok(attached)
    }

    async fn rejoin(&mut self, join: &Up) -> Result<(), urf::station::Error> {
        if let Some(link) = &self.link {
            link.speaker.send(join).await?;
        } else {
            let (speaker, listener) = self.bus.attach().await?;
            speaker.send(join).await?;
            self.link = Some(Link { speaker, listener });
        }
        self.left = false;
        Ok(())
    }

    pub(super) fn caller(&self) -> &station::Id {
        &self.caller
    }

    pub(super) fn mine(&self, member: &Member) -> bool {
        member.node == Node::Here && member.callsign.eq_ignore_ascii_case(&self.caller.to_string())
    }

    pub(super) async fn say(&self, up: Up) {
        let said = match &self.link {
            Some(link) => link.speaker.send(&up).await,
            None => Err(urf::station::Error::Malformed("bus stream")),
        };
        if let Err(e) = said {
            log::info!("{} {}: {e}", self.kind, self.caller);
        }
    }

    pub(super) async fn leave(&mut self, leave: Up) {
        self.say(leave).await;
        self.left = true;
    }

    pub(super) async fn heard(&mut self) -> Result<Down, Gone> {
        let Some(link) = &mut self.link else { return Err(Gone::Ended) };
        let gone = match link.listener.next().await {
            Ok(Some(down)) => return Ok(down),
            Err(e) if e.fell_behind() => Gone::Behind,
            Ok(None) | Err(_) => Gone::Ended,
        };
        self.link = None;
        Err(gone)
    }
}

pub(super) trait Relay: Send {
    const BEHIND: &'static str;

    fn attached(&mut self) -> &mut Attached;

    fn rejoin(&mut self) -> Up;

    async fn typed(&mut self, line: &str) -> Then;

    fn heard(&mut self, down: &Down) -> Option<String>;
}

pub(super) async fn gone(tty: &mut Tty, gone: Gone, behind: &str) -> Option<Leave> {
    if let Gone::Behind = gone {
        let _ = tty.send(behind).await;
    }
    Some(Leave::Back)
}

pub(super) async fn renew<M: Relay>(mode: &mut M, tty: &mut Tty) -> Result<(), Leave> {
    if mode.attached().link.is_some() && !mode.attached().left {
        return Ok(());
    }
    let join = mode.rejoin();
    let attached = mode.attached();
    if let Err(e) = attached.rejoin(&join).await {
        let _ = tty.send(&unavailable(attached.kind)(e)).await;
        return Err(Leave::Back);
    }
    Ok(())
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
