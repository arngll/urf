// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use urf::wire::calls::{Cause, Connected, ListenEvent, Outcome, Protocol, Ringing};
use urf::wire::{Found, Local, Settings};

use super::calls::{Table, Underway};
use super::circuit::Up;
use super::descriptor::Names;
use super::rings::Rings;
use super::{Number, Refused};
use crate::listener::Answer;
use crate::session::{self, Ask, Clear, Received, Tunes};
use crate::switch::{self, Discarded};

const HEARD_MOST: usize = session::UP_CAPACITY;

pub(crate) struct Waiting<S> {
    answer: Option<Answer<S>>,
    heard: VecDeque<Received>,
    discarded: Option<Arc<Discarded>>,
}

impl<S: Tunes + Clone + Send + 'static> Waiting<S> {
    pub(crate) fn new(answer: Answer<S>, discarded: Option<Arc<Discarded>>) -> Self {
        Self { answer: Some(answer), heard: VecDeque::new(), discarded }
    }

    async fn abandoned(&mut self) -> session::Closed {
        match &mut self.answer {
            Some(Answer::Held(held)) => held.abandoned().await,
            Some(Answer::Up(session)) => loop {
                if self.heard.len() >= HEARD_MOST {
                    session.ended().await;
                }
                match session.recv().await {
                    Some(Received::Closed(why)) => return why,
                    Some(received) => self.heard.push_back(received),
                    None => return session::Closed::DaemonShutdown,
                }
            },
            None => std::future::pending().await,
        }
    }

    async fn accept(
        mut self,
        settings: Settings<S>,
    ) -> Result<(session::Established, Up), session::Closed> {
        let mut heard = std::mem::take(&mut self.heard);
        let (mut session, live) = match self.answer.take() {
            Some(Answer::Held(held)) => (held.accept(settings).await?, Settings::default()),
            Some(Answer::Up(session)) => (session, settings),
            None => return Err(session::Closed::DaemonShutdown),
        };
        loop {
            let said = match heard.pop_front() {
                Some(said) => Some(said),
                None => session.recv().await,
            };
            match said {
                Some(Received::Connected(established)) => {
                    for setting in live.iter() {
                        session.tune(Ask::Set(setting.clone())).await;
                    }
                    return Ok((established, Up { session, heard, inbound: true }));
                }
                Some(Received::Closed(why)) => return Err(why),
                Some(_) => {}
                None => return Err(session::Closed::DaemonShutdown),
            }
        }
    }

    fn refuse(mut self, clear: Option<Clear>) {
        if let Some(Answer::Held(held)) = self.answer.take_if(|a| matches!(a, Answer::Held(_))) {
            held.refuse(clear);
        }
    }
}

impl<S> Drop for Waiting<S> {
    fn drop(&mut self) {
        let (Some(Answer::Up(mut session)), Some(discarded)) =
            (self.answer.take(), self.discarded.take())
        else {
            return;
        };
        session.close();
        let unread = std::iter::from_fn(|| session.read_now());
        for received in self.heard.drain(..).chain(unread) {
            if let Received::Data { data, .. } | Received::Qualified(data) = received {
                discarded.text(&data);
            }
        }
    }
}

type Answered<P> = Result<Outcome<P>, Refused>;

enum Command<P: Protocol> {
    Answer(Settings<P::Setting>, oneshot::Sender<Answered<P>>),
    Reject(Option<Clear>, oneshot::Sender<Found>),
}

pub(crate) struct Handle<P: Protocol> {
    commands: mpsc::UnboundedSender<Command<P>>,
    caller: Arc<P::Caller>,
    endpoint: Number,
    underway: Underway,
}

pub(crate) struct Mailbox<P: Protocol>(mpsc::UnboundedReceiver<Command<P>>);

pub(crate) fn mailbox<P: Protocol>(caller: P::Caller, endpoint: Number) -> (Handle<P>, Mailbox<P>) {
    let (commands, mailbox) = mpsc::unbounded_channel();
    let underway = Underway::begin();
    (Handle { commands, caller: Arc::new(caller), endpoint, underway }, Mailbox(mailbox))
}

impl<P: Protocol> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            caller: Arc::clone(&self.caller),
            endpoint: self.endpoint,
            underway: self.underway.clone(),
        }
    }
}

impl<P: Protocol> Handle<P> {
    pub(crate) fn underway(&self) -> Option<(P::Caller, Timestamp)> {
        self.underway.since().map(|since| ((*self.caller).clone(), since))
    }

    pub(crate) fn endpoint(&self) -> Number {
        self.endpoint
    }

    pub(crate) fn over(&self) {
        self.underway.end();
    }

    async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command<P>,
    ) -> Result<T, Refused> {
        let (reply, replied) = oneshot::channel();
        self.commands.send(command(reply)).map_err(|_| Refused::Forgotten)?;
        replied.await.map_err(|_| Refused::Forgotten)
    }

    pub(crate) async fn answer(
        &self,
        settings: Settings<P::Setting>,
    ) -> Result<Outcome<P>, Refused> {
        self.ask(|reply| Command::Answer(settings, reply)).await?
    }

    pub(crate) async fn reject(&self, clear: Option<Clear>) -> Result<Found, Refused> {
        self.ask(|reply| Command::Reject(clear, reply)).await
    }
}

enum Over<P: Protocol> {
    Answered(Connected<P>),
    Rejected,
    Unanswered,
    Abandoned(Cause<P::Ended>),
}

impl<P: Rings> Over<P> {
    fn outcome(&self) -> Outcome<P> {
        match self {
            Self::Answered(connected) => Outcome::Connected(connected.clone()),
            Self::Rejected => Outcome::Failed(Cause::Local(Local::Abandoned)),
            Self::Unanswered => Outcome::Failed(Cause::Local(Local::Unanswered)),
            Self::Abandoned(Cause::Local(why)) => Outcome::Failed(Cause::Local(*why)),
            Self::Abandoned(Cause::Protocol(why)) => Outcome::Failed(P::not_connected(why.clone())),
        }
    }

    fn found(&self) -> Found {
        match self {
            Self::Answered(_) => Found::Connected,
            Self::Rejected | Self::Unanswered | Self::Abandoned(_) => Found::Ended,
        }
    }
}

enum Reply<P: Protocol> {
    Answer(oneshot::Sender<Answered<P>>),
    Reject(oneshot::Sender<Found>),
}

pub(crate) struct Call<P: Rings> {
    pub(crate) names: Names,
    pub(crate) caller: P::Caller,
    pub(crate) waiting: Waiting<P::Setting>,
    pub(crate) mailbox: Mailbox<P>,
    pub(crate) table: Arc<Table<P>>,
    pub(crate) switch: switch::Handle,
}

pub(crate) struct Ended<P: Protocol> {
    over: Over<P>,
    reply: Option<Reply<P>>,
    mailbox: Mailbox<P>,
}

impl<P: Rings> Call<P> {
    pub(crate) async fn ring(
        mut self,
        answer_time: impl Future<Output = ()>,
        mut end: oneshot::Receiver<Local>,
    ) -> Ended<P> {
        let mut answer_time = std::pin::pin!(answer_time);
        let asked = loop {
            let command = tokio::select! {
                biased;
                why = self.waiting.abandoned() => break Err(Over::Abandoned(P::ended(why))),
                why = &mut end => {
                    break Err(Over::Abandoned(Cause::Local(why.unwrap_or(Local::Stopping))));
                }
                Some(command) = self.mailbox.0.recv() => command,
                () = &mut answer_time => break Err(Over::Unanswered),
            };
            match command {
                Command::Answer(settings, reply) => match P::takes(&self.caller, &settings) {
                    Ok(()) => break Ok(Command::Answer(settings, reply)),
                    Err(refused) => drop(reply.send(Err(refused))),
                },
                command @ Command::Reject(..) => break Ok(command),
            }
        };
        let Self { names, caller, waiting, mailbox, table, switch } = self;
        let (over, reply) = match asked {
            Ok(Command::Answer(settings, reply)) => {
                let over = match waiting.accept(settings.clone()).await {
                    Ok((up, held)) => {
                        let established = P::established(&caller, &up, &settings, |beneath| {
                            switch.link_on(beneath)
                        });
                        table
                            .connect(names, established, held)
                            .map_or(Over::Abandoned(Cause::Local(Local::OwnerGone)), Over::Answered)
                    }
                    Err(why) => Over::Abandoned(P::ended(why)),
                };
                (over, Some(Reply::Answer(reply)))
            }
            Ok(Command::Reject(clear, reply)) => {
                waiting.refuse(clear);
                (Over::Rejected, Some(Reply::Reject(reply)))
            }
            Err(over) => (over, None),
        };
        Ended { over, reply, mailbox }
    }
}

impl<P: Rings> Ended<P> {
    pub(crate) fn event(&self, ringing: Ringing<P>) -> Option<ListenEvent<P>> {
        match &self.over {
            Over::Answered(_) | Over::Rejected => None,
            Over::Unanswered => Some(ListenEvent::Unanswered(ringing)),
            Over::Abandoned(why) => Some(ListenEvent::Abandoned(ringing, why.clone())),
        }
    }

    pub(crate) async fn remembered(self, retention: impl Future<Output = ()>) {
        let Self { over, reply, mut mailbox } = self;
        match reply {
            Some(Reply::Answer(reply)) => drop(reply.send(Ok(over.outcome()))),
            Some(Reply::Reject(reply)) => drop(reply.send(Found::Live)),
            None => {}
        }
        let mut retention = std::pin::pin!(retention);
        loop {
            tokio::select! {
                () = &mut retention => return,
                Some(command) = mailbox.0.recv() => match command {
                    Command::Answer(_, reply) => drop(reply.send(Ok(over.outcome()))),
                    Command::Reject(_, reply) => drop(reply.send(over.found())),
                },
            }
        }
    }
}
