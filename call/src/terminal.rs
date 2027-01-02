// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::io;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossterm::event::{Event as Typed, EventStream, KeyEventKind};
use futures_util::StreamExt;
use ratatui::DefaultTerminal;
use ratatui::backend::Backend;
use rustix::process::{Signal, kill_current_process_group};
use tokio::sync::mpsc;
use urf::shutdown::Signals;

use crate::circuit::{Asked, Call, Outgoing};
use crate::conversation::{Act, Conversation, Event};
use crate::files::Files;
use crate::screen;

const TO_LEAVE: Duration = Duration::from_secs(1);

pub(crate) async fn run(asked: Asked, files: Files) -> io::Result<bool> {
    let signals = Signals::register()?;
    let terminal = ratatui::try_init().inspect_err(|_| ratatui::restore())?;
    let ended = talk(terminal, asked, files, signals).await;
    ratatui::restore();
    ended
}

async fn talk(
    terminal: DefaultTerminal,
    asked: Asked,
    files: Files,
    mut signals: Signals,
) -> io::Result<bool> {
    let mut keys = EventStream::new();
    let page = screen::page(terminal.size()?);
    let conversation = Conversation::new(asked.called.clone(), page);
    let line = Line::call(asked.clone());
    let mut desk = Desk { terminal, conversation, line, files, asked };
    loop {
        desk.draw()?;
        let event = tokio::select! {
            typed = keys.next() => typed_event(&typed.ok_or(io::ErrorKind::UnexpectedEof)??),
            Some(event) = desk.line.call.event() => Some(Event::Call { event }),
            _ = signals.next() => break,
        };
        let Some(event) = event else { continue };
        if desk.take(event)?.is_break() {
            break;
        }
    }
    Ok(leave(desk.line, &desk.conversation).await)
}

fn typed_event(typed: &Typed) -> Option<Event> {
    match typed {
        Typed::Key(key) if key.kind != KeyEventKind::Release => Some(Event::Key { key: *key }),
        Typed::Resize(width, height) => {
            Some(Event::Resized { page: screen::page((*width, *height).into()) })
        }
        _ => None,
    }
}

struct Desk {
    terminal: DefaultTerminal,
    conversation: Conversation,
    line: Line,
    files: Files,
    asked: Asked,
}

impl Desk {
    fn draw(&mut self) -> io::Result<()> {
        let Self { terminal, conversation, .. } = self;
        terminal.draw(|frame| screen::draw(frame, conversation, Instant::now()))?;
        Ok(())
    }

    fn take(&mut self, event: Event) -> io::Result<ControlFlow<()>> {
        let mut acts = VecDeque::from(self.conversation.take(event, Instant::now()));
        while let Some(act) = acts.pop_front() {
            match act {
                Act::Send { octets } => self.line.write(Some(octets)),
                Act::End => self.line.write(None),
                Act::CallAgain => self.line = Line::call(self.asked.clone()),
                Act::Suspend => self.terminal = suspended()?,
                Act::Leave => return Ok(ControlFlow::Break(())),
                Act::File(act) => {
                    if let Some(came) = self.files.run(act) {
                        let now = Instant::now();
                        acts.extend(self.conversation.take(Event::File { came }, now));
                    }
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }
}

fn suspended() -> io::Result<DefaultTerminal> {
    ratatui::restore();
    kill_current_process_group(Signal::TSTP)?;
    let mut terminal = ratatui::try_init()?;
    terminal.backend_mut().clear()?;
    Ok(terminal)
}

async fn leave(mut line: Line, conversation: &Conversation) -> bool {
    line.call.abort();
    let over = async { while line.call.event().await.is_some() {} };
    let _ = tokio::time::timeout(TO_LEAVE, over).await;
    conversation.ended_normally()
}

struct Line {
    call: Call,
    writes: mpsc::UnboundedSender<Option<Bytes>>,
}

impl Line {
    fn call(asked: Asked) -> Self {
        let call = Call::place(asked);
        let (writes, waiting) = mpsc::unbounded_channel();
        tokio::spawn(write(waiting, call.outgoing()));
        Self { call, writes }
    }

    fn write(&self, octets: Option<Bytes>) {
        let _ = self.writes.send(octets);
    }
}

async fn write(mut waiting: mpsc::UnboundedReceiver<Option<Bytes>>, outgoing: Outgoing) {
    while let Some(write) = waiting.recv().await {
        let Some(octets) = write else {
            return outgoing.disconnect().await;
        };
        if !outgoing.send(octets).await {
            return;
        }
    }
}
