// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use urf::wire::calls::{Cause, Connected, ListenEvent, Outcome, Protocol, Ringing};
use urf::wire::{Local, Settings};

use super::calls::Table;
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
    Reject(Option<Clear>, oneshot::Sender<()>),
}

pub(crate) struct Handle<P: Protocol> {
    commands: mpsc::UnboundedSender<Command<P>>,
    caller: Arc<P::Caller>,
    endpoint: Number,
    since: Timestamp,
}

pub(crate) struct Mailbox<P: Protocol>(mpsc::UnboundedReceiver<Command<P>>);

pub(crate) fn mailbox<P: Protocol>(caller: P::Caller, endpoint: Number) -> (Handle<P>, Mailbox<P>) {
    let (commands, mailbox) = mpsc::unbounded_channel();
    let since = Timestamp::now();
    (Handle { commands, caller: Arc::new(caller), endpoint, since }, Mailbox(mailbox))
}

impl<P: Protocol> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            caller: Arc::clone(&self.caller),
            endpoint: self.endpoint,
            since: self.since,
        }
    }
}

impl<P: Protocol> Handle<P> {
    pub(crate) fn caller(&self) -> &P::Caller {
        &self.caller
    }

    pub(crate) fn since(&self) -> Timestamp {
        self.since
    }

    pub(crate) fn endpoint(&self) -> Number {
        self.endpoint
    }

    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command<P>) -> Option<T> {
        let (reply, replied) = oneshot::channel();
        self.commands.send(command(reply)).ok()?;
        replied.await.ok()
    }

    pub(crate) async fn answer(
        &self,
        settings: Settings<P::Setting>,
    ) -> Result<Outcome<P>, Refused> {
        self.ask(|reply| Command::Answer(settings, reply)).await.unwrap_or(Err(Refused::Ended))
    }

    pub(crate) async fn reject(&self, clear: Option<Clear>) -> Option<()> {
        self.ask(|reply| Command::Reject(clear, reply)).await
    }
}

pub(crate) enum Over<P: Protocol> {
    Answered(Connected<P>, oneshot::Sender<Answered<P>>),
    Failed(Cause<P::Ended>, oneshot::Sender<Answered<P>>),
    Rejected(oneshot::Sender<()>),
    Unanswered,
    Abandoned(Cause<P::Ended>),
}

impl<P: Rings> Over<P> {
    pub(crate) fn told(self, table: &Table<P>, ringing: Ringing<P>) -> Option<ListenEvent<P>> {
        match self {
            Self::Answered(connected, reply) => {
                if let Err(Ok(unread)) = reply.send(Ok(Outcome::Connected(connected))) {
                    table.let_go(&unread);
                }
                None
            }
            Self::Failed(why, reply) => {
                let _ = reply.send(Ok(Outcome::Failed(failed::<P>(why.clone()))));
                Some(ListenEvent::Abandoned(ringing, why))
            }
            Self::Rejected(reply) => {
                let _ = reply.send(());
                None
            }
            Self::Unanswered => Some(ListenEvent::Unanswered(ringing)),
            Self::Abandoned(why) => Some(ListenEvent::Abandoned(ringing, why)),
        }
    }
}

fn failed<P: Rings>(why: Cause<P::Ended>) -> Cause<P::NotConnected> {
    match why {
        Cause::Local(why) => Cause::Local(why),
        Cause::Protocol(why) => P::not_connected(why),
    }
}

pub(crate) struct Call<P: Rings> {
    pub(crate) names: Names,
    pub(crate) caller: P::Caller,
    pub(crate) waiting: Waiting<P::Setting>,
    pub(crate) mailbox: Mailbox<P>,
    pub(crate) table: Arc<Table<P>>,
    pub(crate) switch: switch::Handle,
}

impl<P: Rings> Call<P> {
    pub(crate) async fn ring(
        mut self,
        answer_time: impl Future<Output = ()>,
        mut end: oneshot::Receiver<Local>,
    ) -> Over<P> {
        let mut answer_time = std::pin::pin!(answer_time);
        loop {
            let command = tokio::select! {
                biased;
                why = self.waiting.abandoned() => return Over::Abandoned(P::ended(why)),
                why = &mut end => {
                    return Over::Abandoned(Cause::Local(why.unwrap_or(Local::Stopping)));
                }
                Some(command) = self.mailbox.0.recv() => command,
                () = &mut answer_time => return Over::Unanswered,
            };
            match command {
                Command::Answer(settings, reply) => match P::takes(&self.caller, &settings) {
                    Ok(()) => return self.answer(settings, reply).await,
                    Err(refused) => drop(reply.send(Err(refused))),
                },
                Command::Reject(clear, reply) => {
                    self.waiting.refuse(clear);
                    return Over::Rejected(reply);
                }
            }
        }
    }

    async fn answer(
        self,
        settings: Settings<P::Setting>,
        reply: oneshot::Sender<Answered<P>>,
    ) -> Over<P> {
        let Self { names, caller, waiting, table, switch, .. } = self;
        let (up, held) = match waiting.accept(settings.clone()).await {
            Ok(accepted) => accepted,
            Err(why) => return Over::Failed(P::ended(why), reply),
        };
        let established =
            P::established(&caller, &up, &settings, |beneath| switch.link_on(beneath));
        match table.connect(names, established, held) {
            Ok(connected) => Over::Answered(connected, reply),
            Err(_) => Over::Failed(Cause::Local(Local::OwnerGone), reply),
        }
    }
}
