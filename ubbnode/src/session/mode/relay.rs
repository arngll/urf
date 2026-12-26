// SPDX-License-Identifier: ISC

use chatd_client::conference::{Attributes, Conferences, Down, Member, Node, Seated, Topic};
use urf::station;
use urf_term::{LINE_TOO_LONG, Tty, Typed};

use super::{Kind, Leave, unavailable};
use crate::session::State;

pub(super) enum Then {
    Show(Option<String>),
    Leave(Option<Leave>),
}

pub(super) struct Attached {
    conferences: Conferences,
    seated: Seated,
    joined: bool,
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
    ) -> Result<(Self, Vec<Member>), chatd_client::Error> {
        let mut seated = conferences.sit(&caller, topic.conference()).await?;
        let members = seated.join(topic, attributes).await?;
        Ok((Self { conferences, seated, joined: true, caller, kind }, members))
    }

    pub(super) async fn enter(
        &mut self,
        topic: &Topic,
        attributes: &Attributes,
    ) -> Result<Vec<Member>, chatd_client::Error> {
        if !self.joined {
            self.seated = self.conferences.sit(&self.caller, topic.conference()).await?;
        }
        let members = self.seated.join(topic, attributes).await?;
        self.joined = true;
        Ok(members)
    }

    pub(super) fn mine(&self, member: &Member) -> bool {
        member.node == Node::Seat(self.seated.seat())
    }

    pub(super) fn answers_to(&self, who: &str, attributes: &Attributes) -> bool {
        who.eq_ignore_ascii_case(&self.caller.to_string())
            || (!attributes.name.is_empty() && who.eq_ignore_ascii_case(&attributes.name))
    }

    pub(super) fn conferences(&self) -> &Conferences {
        &self.conferences
    }

    pub(super) fn seated(&mut self) -> &mut Seated {
        &mut self.seated
    }

    pub(super) fn told<T: Default>(&self, told: Result<T, chatd_client::Error>) -> T {
        told.unwrap_or_else(|e| {
            log::info!("{} {}: {e}", self.kind, self.caller);
            T::default()
        })
    }

    pub(super) async fn leave(&mut self, topic: &Topic) {
        let left = self.seated.leave(topic).await;
        self.told(left);
        self.joined = false;
    }

    pub(super) async fn heard(&mut self) -> Option<Down> {
        let down = self.seated.next().await;
        if down.is_none() {
            self.joined = false;
        }
        down
    }
}

pub(super) trait Relay: Send {
    fn attached(&mut self) -> &mut Attached;

    async fn rejoin(&mut self) -> Result<Option<String>, chatd_client::Error>;

    async fn typed(&mut self, line: &str) -> Then;

    fn heard(&mut self, down: &Down) -> Option<String>;
}

pub(super) async fn renew<M: Relay>(mode: &mut M, tty: &mut Tty) -> Result<(), Leave> {
    let attached = mode.attached();
    if attached.joined {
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
    let mut output = state.output_once_quiet(tty);
    loop {
        let idle_deadline = state.idle_deadline();
        let shown = tokio::select! {
            typed = tty.read_line() => {
                let Ok(typed) = typed else { return None };
                state.touch();
                match typed {
                    Typed::Line(line) => match mode.typed(&String::from_utf8_lossy(&line)).await {
                        Then::Show(shown) => shown,
                        Then::Leave(leave) => return leave,
                    },
                    Typed::TooLong => Some(LINE_TOO_LONG.to_owned()),
                }
            }
            heard = mode.attached().heard() => {
                let Some(down) = heard else {
                    let kind = mode.attached().kind;
                    let _ = tty.send(&format!("*** {kind} has closed, so you have left it.\n")).await;
                    return Some(Leave::Back);
                };
                mode.heard(&down)
            }
            () = output.moved() => {
                state.touch();
                None
            }
            () = tokio::time::sleep_until(idle_deadline) => {
                tty.timed_out().await;
                state.touch();
                return Some(Leave::Back);
            }
        };
        if let Some(text) = shown {
            if tty.send(&text).await.is_err() {
                return None;
            }
            output = state.output_once_quiet(tty);
        }
    }
}
