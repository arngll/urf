// SPDX-License-Identifier: ISC

use async_trait::async_trait;

use crate::command::stack::CommandStack;
use crate::session::mode::{Leave, Mode, Next};
use crate::session::{Delivered, State};
use urf_mail::message;
use urf_term::{LINE_TOO_LONG, Tty, Typed};

/// Responses produced by a text UI for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Text to send to the user.
    Output(String),
    Message(message::Name, String),
    /// End the session (BYE / QUIT).
    Disconnect,
    /// Switch to another session mode.
    Transition(Next),
    Back,
}

pub(crate) enum Collected {
    More,
    Said(Vec<Response>),
    Done(Vec<Response>),
}

pub(crate) enum Aside {
    Say(String),
    Hangup,
}

#[async_trait]
pub(crate) trait LineUi: Send {
    type Collect: Send;

    fn stack(&self) -> &CommandStack;

    async fn greeting(&mut self, state: &State) -> Option<String>;

    fn prompt(&self, state: &State) -> String;

    async fn process_line(&mut self, line: &str, state: &mut State) -> Vec<Response>;

    async fn shown(&mut self, name: &message::Name, state: &State) {
        let _ = (name, state);
    }

    fn to_collect(&mut self) -> Option<Self::Collect>;

    fn begin(&self, collect: &Self::Collect) -> Vec<Response>;

    async fn collected(
        &mut self,
        collect: &mut Self::Collect,
        line: &str,
        state: &mut State,
    ) -> Collected;

    async fn aside(&mut self, state: &State) -> Aside;
}

pub(crate) struct LineMode<U> {
    ui: U,
}

enum Got {
    Typed(Typed),
    Gone,
    Aside(Aside),
    Moved,
    Idle,
}

impl<U: LineUi> LineMode<U> {
    pub(crate) fn new(ui: U) -> Self {
        Self { ui }
    }

    async fn say(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
        responses: Vec<Response>,
    ) -> Result<(), Option<Leave>> {
        for resp in responses {
            match resp {
                Response::Output(text) => {
                    if tty.send(&text).await.is_err() {
                        return Err(None);
                    }
                }
                Response::Message(name, text) => {
                    let Ok(delivered) = state.deliver(tty, &text).await else {
                        return Err(None);
                    };
                    match delivered {
                        Delivered::Yes => self.ui.shown(&name, state).await,
                        Delivered::Unknown => log::debug!("line mode: {name} may not have arrived"),
                        Delivered::Idle => {
                            tty.timed_out().await;
                            log::debug!("line mode: idle timeout while sending {name}");
                            return Err(None);
                        }
                    }
                }
                Response::Disconnect => {
                    let _ = tty.send(&format!("73 de {}\n", state.node_id())).await;
                    return Err(None);
                }
                Response::Transition(next) => return Err(Some(Leave::To(next))),
                Response::Back => return Err(Some(Leave::Back)),
            }
        }
        Ok(())
    }

    async fn next_line(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
    ) -> Result<String, Option<Leave>> {
        let mut output = state.output(tty);
        loop {
            let deadline = state.idle_deadline();
            let got = tokio::select! {
                typed = tty.read_line() => match typed {
                    Ok(typed) => Got::Typed(typed),
                    Err(e) => {
                        log::debug!("line mode: {e}");
                        Got::Gone
                    }
                },
                aside = self.ui.aside(state) => Got::Aside(aside),
                () = output.moved() => Got::Moved,
                () = tokio::time::sleep_until(deadline) => Got::Idle,
            };
            match got {
                Got::Typed(Typed::Line(line)) => {
                    state.touch();
                    return Ok(String::from_utf8_lossy(&line).into_owned());
                }
                Got::Typed(Typed::TooLong) => {
                    state.touch();
                    if tty.send(LINE_TOO_LONG).await.is_err() {
                        return Err(None);
                    }
                    output = state.output(tty);
                }
                Got::Gone | Got::Aside(Aside::Hangup) => return Err(None),
                Got::Aside(Aside::Say(text)) => {
                    if tty.send(&text).await.is_err() {
                        return Err(None);
                    }
                    output = state.output_once_quiet(tty);
                }
                Got::Moved => state.touch(),
                Got::Idle => {
                    tty.timed_out().await;
                    log::debug!("line mode: idle timeout");
                    return Err(None);
                }
            }
        }
    }

    async fn serve(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
    ) -> Result<std::convert::Infallible, Option<Leave>> {
        if let Some(greeting) = self.ui.greeting(state).await
            && tty.send(&greeting).await.is_err()
        {
            return Err(None);
        }
        loop {
            if !self.ui.stack().defining() && tty.send(&self.ui.prompt(state)).await.is_err() {
                return Err(None);
            }
            let line = self.next_line(tty, state).await?;
            let said = self.ui.process_line(&line, state).await;
            self.say(tty, state, said).await?;
            if let Some(mut collect) = self.ui.to_collect() {
                let said = self.ui.begin(&collect);
                self.say(tty, state, said).await?;
                loop {
                    let line = self.next_line(tty, state).await?;
                    match self.ui.collected(&mut collect, &line, state).await {
                        Collected::More => {}
                        Collected::Said(said) => self.say(tty, state, said).await?,
                        Collected::Done(said) => {
                            self.say(tty, state, said).await?;
                            break;
                        }
                    }
                }
            }
        }
    }
}

#[async_trait]
impl<U: LineUi> Mode for LineMode<U> {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        match self.serve(tty, state).await {
            Ok(never) => match never {},
            Err(next) => next,
        }
    }
}

#[cfg(test)]
mod tests;
