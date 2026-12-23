// SPDX-License-Identifier: ISC

use urf::station::conference::{
    Attributes, Conferences, Down, Member, Node, Seat, Subscription, Topic,
};
use urf::tty::Tty;
use urf::types::station;

use super::{Kind, Leave, unavailable};
use crate::session::State;

pub(super) enum Then {
    Show(Option<String>),
    Leave(Option<Leave>),
}

pub(super) struct Attached {
    conferences: Conferences,
    subscription: Option<Subscription>,
    joined: bool,
    seat: Option<Seat>,
    caller: station::Id,
    kind: Kind,
}

impl Attached {
    pub(super) async fn join(
        conferences: Conferences,
        caller: station::Id,
        kind: Kind,
        topic: &Topic,
        attributes: &Attributes,
    ) -> Result<(Self, Vec<Member>), urf::station::Error> {
        let mut attached =
            Self { conferences, subscription: None, joined: false, seat: None, caller, kind };
        let members = attached.enter(topic, attributes).await?;
        Ok((attached, members))
    }

    pub(super) async fn enter(
        &mut self,
        topic: &Topic,
        attributes: &Attributes,
    ) -> Result<Vec<Member>, urf::station::Error> {
        if self.subscription.is_none() {
            let me = self.caller.to_string();
            let subscription = self.conferences.subscribe(topic.conference(), &me).await?;
            self.subscription = Some(subscription);
        }
        let (seat, members) = self.conferences.join(topic, attributes).await?;
        self.seat = Some(seat);
        self.joined = true;
        Ok(members)
    }

    pub(super) fn mine(&self, member: &Member) -> bool {
        self.seat.is_some_and(|seat| member.node == Node::Seat(seat))
    }

    pub(super) fn answers_to(&self, who: &str, attributes: &Attributes) -> bool {
        who.eq_ignore_ascii_case(&self.caller.to_string())
            || (!attributes.name.is_empty() && who.eq_ignore_ascii_case(&attributes.name))
    }

    pub(super) fn conferences(&mut self) -> &mut Conferences {
        &mut self.conferences
    }

    pub(super) fn told<T: Default>(&self, told: Result<T, urf::station::Error>) -> T {
        told.unwrap_or_else(|e| {
            log::info!("{} {}: {e}", self.kind, self.caller);
            T::default()
        })
    }

    pub(super) async fn leave(&mut self, topic: &Topic) {
        let left = self.conferences.leave(topic).await;
        self.told(left);
        self.joined = false;
    }

    pub(super) async fn heard(&mut self) -> Option<Down> {
        let down = self.subscription.as_mut()?.next().await;
        if down.is_none() {
            self.subscription = None;
        }
        down
    }
}

pub(super) trait Relay: Send {
    fn attached(&mut self) -> &mut Attached;

    async fn rejoin(&mut self) -> Result<Option<String>, urf::station::Error>;

    async fn typed(&mut self, line: &str) -> Then;

    fn heard(&mut self, down: &Down) -> Option<String>;
}

pub(super) async fn renew<M: Relay>(mode: &mut M, tty: &mut Tty) -> Result<(), Leave> {
    let attached = mode.attached();
    if attached.subscription.is_some() && attached.joined {
        return Ok(());
    }
    let kind = attached.kind;
    match mode.rejoin().await {
        Ok(shown) => {
            if let Some(shown) = shown {
                let _ = tty.send(&shown).await;
            }
            Ok(())
        }
        Err(e) => {
            let _ = tty.send(&unavailable(kind)(e)).await;
            Err(Leave::Back)
        }
    }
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
                Some(down) => mode.heard(&down),
                None => return Some(Leave::Back),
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
