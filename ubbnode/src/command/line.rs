// SPDX-License-Identifier: ISC

use async_trait::async_trait;
use bstr::{BStr, BString};

use crate::command::stack::CommandStack;
use crate::session::mode::{Leave, Mode, Next};
use crate::session::{Delivered, State};
use urf_mail::message;
use urf_term::{LINE_TOO_LONG, MAX_LINE, Tty, Typed};

/// Responses produced by a text UI for the caller to handle.
#[derive(Debug, PartialEq)]
pub(crate) enum Response {
    /// Text to send to the user.
    Output(BString),
    Message(message::Name, BString),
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

    async fn process_line(&mut self, line: &BStr, state: &mut State) -> Vec<Response>;

    async fn shown(&mut self, name: &message::Name, state: &State) {
        let _ = (name, state);
    }

    fn to_collect(&mut self) -> Option<Self::Collect>;

    fn begin(&self, collect: &Self::Collect) -> Vec<Response>;

    async fn collected(
        &mut self,
        collect: &mut Self::Collect,
        line: &BStr,
        state: &mut State,
    ) -> Collected;

    fn longest_line(&self, collect: &Self::Collect) -> usize {
        let _ = collect;
        MAX_LINE
    }

    fn too_long(&self, collect: &Self::Collect, state: &State) -> Collected {
        let _ = (collect, state);
        Collected::Said(vec![Response::Output(LINE_TOO_LONG.into())])
    }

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

async fn tell(
    state: &mut State,
    tty: &mut Tty,
    text: impl AsRef<[u8]>,
) -> Result<(), Option<Leave>> {
    state.say(tty, text).await.map_err(|stopped| {
        log::debug!("line mode: {stopped}");
        None
    })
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
                Response::Output(text) => tell(state, tty, text).await?,
                Response::Message(name, text) => match state.deliver(tty, &text).await {
                    Ok(Delivered::Yes) => self.ui.shown(&name, state).await,
                    Ok(Delivered::Unknown) => {
                        log::debug!("line mode: {name} may not have arrived");
                    }
                    Err(stopped) => {
                        let _ = state.timed_out(tty).await;
                        log::debug!("line mode: sending {name}: {stopped}");
                        return Err(None);
                    }
                },
                Response::Disconnect => {
                    let goodbye = format!("73 de {}\n", state.node_id());
                    let _ = state.say(tty, goodbye).await;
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
        longest: usize,
    ) -> Result<Typed, Option<Leave>> {
        let mut output = state.output(tty);
        loop {
            let deadline = state.idle_deadline();
            let got = tokio::select! {
                typed = tty.read_line_within(longest) => match typed {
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
                Got::Typed(typed) => {
                    state.touch();
                    return Ok(typed);
                }
                Got::Gone | Got::Aside(Aside::Hangup) => return Err(None),
                Got::Aside(Aside::Say(text)) => {
                    tell(state, tty, text).await?;
                    output = state.output_once_quiet(tty);
                }
                Got::Moved => state.touch(),
                Got::Idle => {
                    let _ = state.timed_out(tty).await;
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
        if let Some(greeting) = self.ui.greeting(state).await {
            tell(state, tty, greeting).await?;
        }
        loop {
            if !self.ui.stack().defining() {
                let prompt = self.ui.prompt(state);
                tell(state, tty, prompt).await?;
            }
            let line = loop {
                match self.next_line(tty, state, MAX_LINE).await? {
                    Typed::Line(line) => break line,
                    Typed::TooLong => tell(state, tty, LINE_TOO_LONG).await?,
                }
            };
            let said = self.ui.process_line(line[..].into(), state).await;
            self.say(tty, state, said).await?;
            while let Some(mut collect) = self.ui.to_collect() {
                let said = self.ui.begin(&collect);
                self.say(tty, state, said).await?;
                loop {
                    let longest = self.ui.longest_line(&collect);
                    let collected = match self.next_line(tty, state, longest).await? {
                        Typed::Line(line) => {
                            self.ui.collected(&mut collect, line[..].into(), state).await
                        }
                        Typed::TooLong => self.ui.too_long(&collect, state),
                    };
                    match collected {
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
