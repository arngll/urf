// SPDX-License-Identifier: ISC

use bstr::{BStr, BString, ByteSlice};
use chatd_client::conference::{Attributes, Conferences, Down, Member, Node, Seated, Topic};
use urf::station;
use urf_term::{LINE_TOO_LONG, Tty, Typed};

use super::{Kind, Leave, unavailable};
use crate::session::State;

pub(super) enum Then {
    Show(Option<BString>),
    End(BString),
    Leave(Option<Leave>),
}

pub(super) fn of_two(before: &str, who: &BStr, between: &str, text: &BStr) -> BString {
    [before.as_bytes(), who, between.as_bytes(), text, b"\n"].concat().into()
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

    pub(super) fn answers_to(&self, who: &BStr, attributes: &Attributes) -> bool {
        who.eq_ignore_ascii_case(self.caller.to_string().as_bytes())
            || (!attributes.name.is_empty() && who.eq_ignore_ascii_case(&attributes.name))
    }

    pub(super) fn conferences(&self) -> &Conferences {
        &self.conferences
    }

    pub(super) fn seated(&mut self) -> &mut Seated {
        &mut self.seated
    }

    pub(super) async fn leave(&mut self, topic: &Topic) {
        if let Err(e) = self.seated.leave(topic).await {
            log::info!("{} {}: leaving: {e}", self.kind, self.caller);
        }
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

    async fn rejoin(&mut self) -> Result<Option<BString>, chatd_client::Error>;

    async fn typed(&mut self, line: &BStr) -> Result<Then, chatd_client::Error>;

    fn heard(&mut self, down: &Down) -> Option<BString>;
}

pub(super) trait FarEnd: Send {
    type Heard: Send;
    type Typed: Send;

    fn takes_typing(&self) -> bool;

    async fn read(tty: &mut Tty) -> Result<Self::Typed, urf_term::Error>;

    async fn next(&mut self) -> Self::Heard;

    fn heard(&mut self, heard: Self::Heard) -> Then;

    async fn typed(&mut self, typed: Self::Typed) -> Then;
}

impl<M: Relay> FarEnd for M {
    type Heard = Option<Down>;
    type Typed = Typed;

    fn takes_typing(&self) -> bool {
        true
    }

    async fn read(tty: &mut Tty) -> Result<Typed, urf_term::Error> {
        tty.read_line().await
    }

    async fn next(&mut self) -> Option<Down> {
        self.attached().heard().await
    }

    fn heard(&mut self, heard: Option<Down>) -> Then {
        if let Some(down) = heard {
            Then::Show(Relay::heard(self, &down))
        } else {
            let kind = self.attached().kind;
            Then::End(format!("*** {kind} has closed, so you have left it.\n").into())
        }
    }

    async fn typed(&mut self, typed: Typed) -> Then {
        let line = match typed {
            Typed::Line(line) => line,
            Typed::TooLong => return Then::Show(Some(LINE_TOO_LONG.into())),
        };
        let kind = self.attached().kind;
        let then = Relay::typed(self, line.as_bstr()).await;
        then.unwrap_or_else(|e| Then::Show(Some(unavailable(kind)(e).into())))
    }
}

pub(super) async fn renew<M: Relay>(
    mode: &mut M,
    tty: &mut Tty,
    state: &mut State,
) -> Result<(), Option<Leave>> {
    let attached = mode.attached();
    if attached.joined {
        return Ok(());
    }
    let kind = attached.kind;
    match mode.rejoin().await {
        Ok(shown) => {
            if let Some(shown) = shown {
                state.say(tty, shown).await.map_err(|_| None)?;
            }
            Ok(())
        }
        Err(e) => {
            let told = state.say(tty, unavailable(kind)(e)).await;
            Err(told.is_ok().then_some(Leave::Back))
        }
    }
}

pub(super) async fn relay<F: FarEnd>(
    far_end: &mut F,
    tty: &mut Tty,
    state: &mut State,
) -> Option<Leave> {
    let mut output = state.output_once_quiet(tty);
    loop {
        let idle_deadline = state.idle_deadline();
        let takes_typing = far_end.takes_typing();
        let then = tokio::select! {
            typed = F::read(tty), if takes_typing => {
                let Ok(typed) = typed else { return None };
                state.touch();
                far_end.typed(typed).await
            }
            heard = far_end.next() => far_end.heard(heard),
            () = output.moved() => {
                state.touch();
                Then::Show(None)
            }
            () = tokio::time::sleep_until(idle_deadline) => {
                let told = state.timed_out(tty).await;
                state.touch();
                return told.is_ok().then_some(Leave::Back);
            }
        };
        match then {
            Then::Show(None) => {}
            Then::Show(Some(text)) => {
                state.touch();
                if let Err(stopped) = state.say(tty, text).await {
                    log::debug!("{}: {stopped}", state.id);
                    return None;
                }
                output = state.output_once_quiet(tty);
            }
            Then::End(why) => {
                return state.say(tty, why).await.is_ok().then_some(Leave::Back);
            }
            Then::Leave(leave) => return leave,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chatd_client::conference::Event;
    use tokio::sync::oneshot;
    use urf::circuit::IdleLimit;
    use urf::station::testing::id;

    use super::*;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::conference_tests::{down, here};
    use crate::test_util::{test_state, within_an_hour};

    struct Listening {
        attached: Attached,
        heard: Option<oneshot::Sender<()>>,
    }

    impl Relay for Listening {
        fn attached(&mut self) -> &mut Attached {
            &mut self.attached
        }

        async fn rejoin(&mut self) -> Result<Option<BString>, chatd_client::Error> {
            Ok(None)
        }

        async fn typed(&mut self, _line: &BStr) -> Result<Then, chatd_client::Error> {
            Ok(Then::Show(None))
        }

        fn heard(&mut self, _down: &Down) -> Option<BString> {
            if let Some(heard) = self.heard.take() {
                let _ = heard.send(());
            }
            Some("KZ2X: hello\n".into())
        }
    }

    #[tokio::test]
    async fn a_caller_who_takes_nothing_leaves_the_conference_at_the_idle_limit() {
        let (conferences, mut fake) = chatd_client::test_util::fake_conferences().await;
        let topic = Topic::Chat(chatd_client::chat::Topic::default());
        let caller = id("W1AW");
        let attributes = Attributes::default();
        let (attached, _members) =
            Attached::join(conferences, caller, Kind::Chat, &topic, &attributes).await.unwrap();
        let (heard, was_heard) = oneshot::channel();
        let mut mode = Listening { attached, heard: Some(heard) };

        let mut io = MockIo::taking_nothing();
        let _user = io.feed();
        let writer = io.tty().writer();
        let queued = Duration::from_millis(10);
        while tokio::time::timeout(queued, writer.write_str("line\n")).await.is_ok() {}

        let mut state = test_state();
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let began = state.last_activity;
        fake.publish(&down(Event::Arrived { topic, member: here("KZ2X", "Dan") }));
        let clock = async {
            was_heard.await.unwrap();
            tokio::time::pause();
        };
        let (left, ()) =
            tokio::join!(within_an_hour(relay(&mut mode, io.tty(), &mut state)), clock);
        assert_eq!(left, None);
        assert_eq!(began.elapsed().as_secs(), 300);
    }
}
