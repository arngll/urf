// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use urf::packet::calls::{Cause, Connected, ListenEvent, Outcome, Protocol, Ring, Ringing};
use urf::packet::wire::{Local, Settings};

use super::calls::Table;
use super::circuit::Up;
use super::descriptor::Names;
use super::handed::Taker;
use super::rings::Rings;
use super::{Number, Refused};
use crate::acks::Elapsing;
use crate::listener::Answer;
use crate::pids::Carries;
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
        carries: Carries,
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
                    return Ok((established, Up { session, heard, inbound: true, carries }));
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
    Hand(Taker, oneshot::Sender<Result<(), Refused>>),
}

pub(crate) struct Rang<P: Protocol> {
    pub(crate) client: Number,
    pub(crate) name: P::Name,
    pub(crate) caller: P::Caller,
    pub(crate) since: Timestamp,
}

pub(crate) struct Handle<P: Protocol> {
    commands: mpsc::UnboundedSender<Command<P>>,
    rang: Arc<Rang<P>>,
    endpoint: Option<Number>,
}

pub(crate) struct Mailbox<P: Protocol>(mpsc::UnboundedReceiver<Command<P>>);

pub(crate) fn mailbox<P: Protocol>(
    rang: Arc<Rang<P>>,
    endpoint: Option<Number>,
) -> (Handle<P>, Mailbox<P>) {
    let (commands, mailbox) = mpsc::unbounded_channel();
    (Handle { commands, rang, endpoint }, Mailbox(mailbox))
}

impl<P: Protocol> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            rang: Arc::clone(&self.rang),
            endpoint: self.endpoint,
        }
    }
}

impl<P: Protocol> Handle<P> {
    pub(crate) fn rang(&self) -> &Rang<P> {
        &self.rang
    }

    pub(crate) fn endpoint(&self) -> Option<Number> {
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

    pub(crate) async fn hand(&self, taker: Taker) -> Result<(), Refused> {
        self.ask(|reply| Command::Hand(taker, reply)).await.unwrap_or(Err(Refused::Ended))
    }
}

pub(crate) enum Over<P: Protocol> {
    Answered(Connected<P>, oneshot::Sender<Answered<P>>),
    Failed(Cause<P::Ended>, oneshot::Sender<Answered<P>>),
    Rejected(oneshot::Sender<()>),
    Handed(oneshot::Sender<Result<(), Refused>>),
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
            Self::Handed(reply) => {
                let _ = reply.send(Ok(()));
                Some(ListenEvent::Handed(ringing))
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
    pub(crate) rang: Arc<Rang<P>>,
    pub(crate) waiting: Waiting<P::Setting>,
    pub(crate) mailbox: Mailbox<P>,
    pub(crate) table: Arc<Table<P>>,
    pub(crate) switch: switch::Handle,
}

struct Taken<P: Protocol> {
    ringing: Ringing<P>,
    ended: CancellationToken,
}

impl<P: Rings> Call<P> {
    pub(crate) async fn ring(
        mut self,
        mut answer_time: Elapsing,
        end: impl Future<Output = Local>,
    ) -> Over<P> {
        let mut end = std::pin::pin!(end);
        loop {
            let command = tokio::select! {
                biased;
                why = self.waiting.abandoned() => return Over::Abandoned(P::ended(why)),
                why = &mut end => return Over::Abandoned(Cause::Local(why)),
                Some(command) = self.mailbox.0.recv() => command,
                () = &mut answer_time => return Over::Unanswered,
            };
            match command {
                Command::Answer(settings, reply) => match P::takes(&self.rang.caller, &settings) {
                    Ok(()) => return self.answer(settings, reply).await,
                    Err(refused) => drop(reply.send(Err(refused))),
                },
                Command::Reject(clear, reply) => {
                    self.waiting.refuse(clear);
                    return Over::Rejected(reply);
                }
                Command::Hand(taker, reply) => match self.hand(taker) {
                    Ok(taken) => {
                        self.ring_apart(answer_time, taken);
                        return Over::Handed(reply);
                    }
                    Err(refused) => drop(reply.send(Err(refused))),
                },
            }
        }
    }

    fn hand(&mut self, taker: Taker) -> Result<Taken<P>, Refused> {
        let owner = taker.client();
        let ended = taker.ended();
        let (handle, mailbox) = mailbox(Arc::clone(&self.rang), None);
        let (ringing, number) = self.table.ring(owner, handle)?;
        let caller = self.rang.caller.clone();
        let ring = Ring { ringing: ringing.clone(), number: number.0, caller };
        if let Err(refused) = taker.take(P::handed(ring)) {
            self.table.forget_ringing(number);
            return Err(refused);
        }
        self.names = Names { number, owner };
        self.mailbox = mailbox;
        Ok(Taken { ringing, ended })
    }

    fn ring_apart(self, answer_time: Elapsing, Taken { ringing, ended }: Taken<P>) {
        let (number, table) = (self.names.number, Arc::clone(&self.table));
        tokio::spawn(async move {
            let owner_gone = async {
                ended.cancelled().await;
                Local::OwnerGone
            };
            let over = self.ring(answer_time, owner_gone).await;
            table.forget_ringing(number);
            over.told(&table, ringing);
        });
    }

    async fn answer(
        self,
        settings: Settings<P::Setting>,
        reply: oneshot::Sender<Answered<P>>,
    ) -> Over<P> {
        let Self { names, rang, waiting, table, switch, .. } = self;
        let carries = P::carries(&rang.name, &rang.caller, &settings, &switch);
        let (up, held) = match waiting.accept(settings.clone(), carries).await {
            Ok(accepted) => accepted,
            Err(why) => return Over::Failed(P::ended(why), reply),
        };
        let established =
            P::established(&rang.caller, &up, &settings, |beneath| switch.link_on(beneath));
        match table.connect(names, established, held) {
            Ok(connected) => Over::Answered(connected, reply),
            Err(_) => Over::Failed(Cause::Local(Local::OwnerGone), reply),
        }
    }
}
