// SPDX-License-Identifier: ISC

mod command;
mod input;
mod lines;
mod moving;
mod up;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use urf::transport::Called;
use urf::yapp::packet::{Block, BlockLength, Header, Text};
use urf::yapp::{Action, Ended, FileEvent};

use crate::circuit;
use crate::destination::{far_end, port_asked_for};
use crate::text::{Decoder, shown};
use command::{Command, LIST, Transfer, Typed};
use input::Input;
pub(crate) use lines::Page;
use lines::{Lines, Row};
use moving::{Moving, TextFile, Yapp, count_of, grouped};
use up::Up;

#[derive(Debug)]
pub(crate) enum Event {
    Key { key: KeyEvent },
    Resized { page: Page },
    Call { event: circuit::Event },
    File { came: Came },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Came {
    Logging { path: PathBuf },
    NotLogging { why: String },
    TextOpened { path: PathBuf },
    Text { octets: Bytes },
    EndOfText,
    YappOpened { header: Header },
    Yapp { event: FileEvent },
    Unusable { why: String },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Send { octets: Bytes },
    End,
    CallAgain,
    Suspend,
    Leave,
    File(FileAct),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileAct {
    Log(LogAct),
    OpenText { path: PathBuf },
    ReadText,
    OpenForYapp { path: PathBuf },
    Read { from: u64, most: BlockLength },
    Create { path: PathBuf },
    Write { block: Block },
    Close,
    Remove,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LogAct {
    Open { path: PathBuf },
    Write { octets: Bytes },
    Close,
}

#[derive(Debug)]
enum State {
    Calling,
    Up(Up),
    Over { normal: bool, how: &'static str, counts: circuit::Counts },
}

pub(crate) struct Conversation {
    called: Called,
    state: State,
    lines: Lines,
    decoder: Decoder,
    input: Input,
    page: Page,
    bottom: Option<Row>,
    held: VecDeque<String>,
    moving: Option<Moving>,
    logging: bool,
    acts: Vec<Act>,
}

impl Conversation {
    pub(crate) fn new(called: Called, page: Page) -> Self {
        let mut conversation = Self {
            called,
            state: State::Calling,
            lines: Lines::default(),
            decoder: Decoder::default(),
            input: Input::default(),
            page,
            bottom: None,
            held: VecDeque::new(),
            moving: None,
            logging: false,
            acts: Vec::new(),
        };
        conversation.notice(&format!("Calling {}.", conversation.called));
        conversation
    }

    pub(crate) fn take(&mut self, event: Event, now: Instant) -> Vec<Act> {
        match event {
            Event::Key { key } => self.key(key, now),
            Event::Resized { page } => self.page = page,
            Event::Call { event } => self.call(event, now),
            Event::File { came } => self.file(came, now),
        }
        std::mem::take(&mut self.acts)
    }

    pub(crate) fn ended_normally(&self) -> bool {
        match &self.state {
            State::Calling => false,
            State::Up(_) => true,
            State::Over { normal, .. } => *normal,
        }
    }

    pub(crate) fn rows(&self) -> Vec<&str> {
        self.lines.page(self.bottom, self.page)
    }

    pub(crate) fn input(&self) -> (&str, &str) {
        self.input.around_the_cursor()
    }

    pub(crate) fn status(&self, now: Instant) -> Vec<Status> {
        let state = match &self.state {
            State::Calling => "calling".to_owned(),
            State::Up(up) if up.ending => "ending".to_owned(),
            State::Up(up) => format!("connected {}", clock(up.time(now))),
            State::Over { how, .. } => (*how).to_owned(),
        };
        let counts = match &self.state {
            State::Calling => None,
            State::Up(Up { counts, .. }) | State::Over { counts, .. } => Some(counts),
        };
        let passed = counts.map(|counts| {
            format!("sent {}, received {}", grouped(counts.sent), grouped(counts.received))
        });
        [
            (Need::Place, Some(self.place())),
            (Need::State, Some(state)),
            (Need::Passed, passed),
            (Need::Resent, counts.map(|counts| format!("{} resent", grouped(counts.resent)))),
            (Need::Moving, self.moving_status(now)),
            (Need::Waiting, self.waiting_status()),
            (Need::Below, self.bottom.map(|_| "more below".to_owned())),
        ]
        .into_iter()
        .filter_map(|(need, text)| Some(Status { need, text: text? }))
        .collect()
    }

    fn place(&self) -> String {
        let port = match &self.state {
            State::Up(up) => Some(&up.port),
            State::Calling | State::Over { .. } => None,
        };
        let called = far_end(&self.called);
        match port.or(port_asked_for(&self.called)) {
            Some(port) => format!("{called} on {port}"),
            None => called,
        }
    }

    fn moving_status(&self, now: Instant) -> Option<String> {
        let waiting = match &self.state {
            State::Up(up) => up.waiting_octets(),
            State::Calling | State::Over { .. } => 0,
        };
        Some(match self.moving.as_ref()? {
            Moving::Text(file) => format!("{}: {}", file.name, count_of(file.lines, "line")),
            Moving::Yapp(yapp) => yapp.progress(waiting, now),
        })
    }

    fn waiting_status(&self) -> Option<String> {
        let sent = match &self.state {
            State::Up(up) => up.waiting_lines(),
            State::Calling | State::Over { .. } => 0,
        };
        let waiting = (sent + self.held.len()) as u64;
        (waiting > 0).then(|| format!("{} waiting", count_of(waiting, "line")))
    }

    fn line(&mut self, text: String) {
        let unfinished = self.decoder.finish();
        self.lines.text(&unfinished);
        self.lines.line(text);
    }

    fn notice(&mut self, text: &str) {
        self.line(format!("*** {text}"));
    }

    fn log(&mut self, octets: &Bytes) {
        if self.logging {
            self.acts.push(Act::File(FileAct::Log(LogAct::Write { octets: octets.clone() })));
        }
    }

    fn key(&mut self, key: KeyEvent, now: Instant) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if control => self.interrupt(),
            KeyCode::Char(ch) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.input.insert(ch);
            }
            KeyCode::Enter => self.enter(now),
            KeyCode::PageUp => self.bottom = self.lines.page_up(self.bottom, self.page),
            KeyCode::PageDown => self.bottom = self.lines.page_down(self.bottom, self.page),
            code => self.edit(code),
        }
    }

    fn edit(&mut self, code: KeyCode) {
        match code {
            KeyCode::Backspace => self.input.delete_before(),
            KeyCode::Delete => self.input.delete_after(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Up => self.input.recall_earlier(),
            KeyCode::Down => self.input.recall_later(),
            _ => {}
        }
    }

    fn interrupt(&mut self) {
        if self.input.is_empty() {
            self.end();
        } else {
            self.input.clear();
        }
    }

    fn enter(&mut self, now: Instant) {
        match Typed::from(self.input.enter()) {
            Typed::Line(line) => self.say(line),
            Typed::Command(command) => self.command(command, now),
            Typed::Refused(why) => self.notice(&why),
        }
    }

    fn say(&mut self, line: String) {
        if matches!(self.state, State::Over { .. }) {
            return self.notice("There is no call.  ~r calls again.");
        }
        self.held.push_back(line);
        self.send_held();
    }

    fn send_held(&mut self) {
        while self.moving.is_none()
            && matches!(&self.state, State::Up(up) if !up.ending)
            && let Some(line) = self.held.pop_front()
        {
            self.send_line(line.into_bytes());
        }
    }

    fn send_line(&mut self, mut line: Vec<u8>) {
        let State::Up(up) = &mut self.state else { return };
        let text = format!("> {}", shown(&line));
        line.push(b'\r');
        let octets = Bytes::from(line);
        up.hand_line(&octets);
        self.line(text);
        self.log(&octets);
        self.acts.push(Act::Send { octets });
    }

    fn command(&mut self, command: Command, now: Instant) {
        match command {
            Command::List => LIST.iter().for_each(|line| self.notice(line)),
            Command::End => self.end(),
            Command::CallAgain => self.call_again(),
            Command::Log { path } => self.acts.push(Act::File(FileAct::Log(LogAct::Open { path }))),
            Command::CloseLog => self.close_log(),
            Command::File(transfer) => self.transfer(transfer, now),
            Command::Suspend => self.acts.push(Act::Suspend),
        }
    }

    fn transfer(&mut self, transfer: Transfer, now: Instant) {
        match transfer {
            Transfer::SendText { path } => self.start(FileAct::OpenText { path }),
            Transfer::SendYapp { path } => self.start(FileAct::OpenForYapp { path }),
            Transfer::ReceiveYapp { name } => {
                if self.can_move_a_file() {
                    self.moving = Some(Moving::Yapp(Yapp::receive(name, now)));
                }
            }
            Transfer::Stop => self.stop(now),
        }
    }

    fn end(&mut self) {
        match &mut self.state {
            State::Up(up) if !up.ending => {
                up.ending = true;
                self.acts.push(Act::End);
            }
            State::Up(_) | State::Calling | State::Over { .. } => self.acts.push(Act::Leave),
        }
    }

    fn call_again(&mut self) {
        if !matches!(self.state, State::Over { .. }) {
            return self.notice("The call has not ended.");
        }
        self.state = State::Calling;
        self.notice(&format!("Calling {}.", self.called));
        self.acts.push(Act::CallAgain);
    }

    fn close_log(&mut self) {
        if std::mem::take(&mut self.logging) {
            self.acts.push(Act::File(FileAct::Log(LogAct::Close)));
            self.notice("The file is closed.");
        } else {
            self.notice("The conversation is not being written to a file.");
        }
    }

    fn can_move_a_file(&mut self) -> bool {
        let why = match (&self.state, &self.moving) {
            (State::Up(up), None) if !up.ending => return true,
            (State::Up(_), Some(_)) => "Another file is being sent or received.  ~s stops it.",
            _ => "There is no call.",
        };
        self.notice(why);
        false
    }

    fn start(&mut self, act: FileAct) {
        if self.can_move_a_file() {
            self.acts.push(Act::File(act));
        }
    }

    fn stop(&mut self, now: Instant) {
        match &mut self.moving {
            None => self.notice("No file is being sent or received."),
            Some(Moving::Yapp(yapp)) => {
                let actions = yapp.transfer.cancel(now);
                self.yapp(actions, now);
            }
            Some(Moving::Text(file)) => {
                let text =
                    format!("{} was stopped after {}.", file.name, count_of(file.lines, "line"));
                self.finish_moving(Some(&text));
            }
        }
    }

    fn finish_moving(&mut self, outcome: Option<&str>) {
        self.moving = None;
        if let Some(outcome) = outcome {
            self.notice(outcome);
        }
        self.send_held();
    }

    fn call(&mut self, event: circuit::Event, now: Instant) {
        match event {
            circuit::Event::Connected { port, over } => {
                self.notice(&format!(
                    "Connected to {} on {port} over {over}.",
                    far_end(&self.called)
                ));
                self.state = State::Up(Up::new(port, now));
                self.send_held();
            }
            circuit::Event::NotConnected { why } => {
                self.over(false, "not connected", &format!("Not connected: {why}."));
            }
            circuit::Event::Text { octets } => self.received(&octets, now),
            circuit::Event::Notice { text } => self.line(text),
            circuit::Event::Through { port } => {
                if let State::Up(up) = &mut self.state {
                    up.port = port;
                }
            }
            circuit::Event::Counted { counts } => self.counted(counts, now),
            circuit::Event::Ended { normal, why } => {
                self.abandon_file();
                self.over(normal, "call ended", &format!("The call ended: {why}."));
            }
        }
    }

    fn abandon_file(&mut self) {
        let notice = match self.moving.take() {
            None => return,
            Some(Moving::Text(file)) => {
                format!("{} was not sent whole: the call ended.", file.name)
            }
            Some(Moving::Yapp(yapp)) => {
                let notice = yapp.when_the_call_ends();
                for action in yapp.transfer.abandon() {
                    if action == Action::Remove {
                        self.acts.push(Act::File(FileAct::Remove));
                    }
                }
                notice
            }
        };
        self.notice(&notice);
    }

    fn over(&mut self, normal: bool, how: &'static str, why: &str) {
        let counts = match &self.state {
            State::Up(up) => up.counts,
            State::Calling | State::Over { .. } => circuit::Counts::default(),
        };
        self.state = State::Over { normal, how, counts };
        self.notice(why);
        for line in std::mem::take(&mut self.held) {
            self.notice(&format!("Not sent: {}", shown(line.as_bytes())));
        }
        self.notice("~r calls again, and ~. leaves.");
    }

    fn received(&mut self, octets: &Bytes, now: Instant) {
        if let Some(Moving::Yapp(yapp)) = &mut self.moving {
            let actions = yapp.transfer.received(octets, now);
            return self.yapp(actions, now);
        }
        let text = self.decoder.decode(octets);
        self.lines.text(&text);
        self.log(octets);
    }

    fn counted(&mut self, counts: circuit::Counts, now: Instant) {
        let State::Up(up) = &mut self.state else { return };
        up.count(counts, now);
        if let Some(Moving::Yapp(yapp)) = &mut self.moving {
            if up.waiting_octets() > 0 {
                yapp.transfer.still_sending(now);
            }
            let actions = yapp.transfer.expired(now);
            self.yapp(actions, now);
        }
        self.read_on();
    }

    fn read_on(&mut self) {
        let State::Up(up) = &self.state else { return };
        if !up.has_room() {
            return;
        }
        let act = match &mut self.moving {
            Some(Moving::Text(file)) if !file.reading => {
                file.reading = true;
                Some(FileAct::ReadText)
            }
            Some(Moving::Yapp(yapp)) => {
                yapp.wanted.take().map(|(from, most)| FileAct::Read { from, most })
            }
            Some(Moving::Text(_)) | None => None,
        };
        self.acts.extend(act.map(Act::File));
    }

    fn file(&mut self, came: Came, now: Instant) {
        match came {
            Came::Logging { path } => {
                self.logging = true;
                let path = shown(path.as_os_str().as_encoded_bytes());
                self.notice(&format!("The conversation is written to {path} from here on."));
            }
            Came::NotLogging { why } => {
                self.logging = false;
                self.notice(&format!("The conversation is not written to a file: {why}."));
            }
            Came::TextOpened { path } => self.send_text(&path),
            Came::Text { octets } => self.text_read(&octets),
            Came::EndOfText => self.text_sent(),
            Came::YappOpened { header } => {
                let (yapp, actions) = Yapp::send(header, now);
                self.moving = Some(Moving::Yapp(yapp));
                self.yapp(actions, now);
            }
            Came::Yapp { event } => self.yapp_file(event, now),
            Came::Unusable { why } => self.finish_moving(Some(&format!("{why}."))),
        }
    }

    fn send_text(&mut self, path: &Path) {
        self.moving = Some(Moving::Text(TextFile::new(path)));
        self.read_on();
    }

    fn text_read(&mut self, octets: &Bytes) {
        let Some(Moving::Text(file)) = &mut self.moving else { return };
        file.reading = false;
        for line in file.lines_of(octets) {
            self.send_line(line);
        }
        self.read_on();
    }

    fn text_sent(&mut self) {
        let Some(Moving::Text(mut file)) = self.moving.take() else { return };
        if let Some(line) = file.last_line() {
            self.send_line(line);
        }
        let sent = format!("{} was sent: {}.", file.name, count_of(file.lines, "line"));
        self.finish_moving(Some(&sent));
    }

    fn yapp_file(&mut self, event: FileEvent, now: Instant) {
        let Some(Moving::Yapp(yapp)) = &mut self.moving else {
            if event == FileEvent::Opened {
                self.acts.push(Act::File(FileAct::Remove));
            }
            return;
        };
        let received = if event == FileEvent::Closed { yapp.closed() } else { None };
        let actions = yapp.transfer.file(event, now);
        if let Some(received) = received {
            self.notice(&received);
        }
        self.yapp(actions, now);
    }

    fn yapp(&mut self, actions: Vec<Action>, now: Instant) {
        for action in actions {
            self.yapp_action(action, now);
        }
    }

    fn yapp_action(&mut self, action: Action, now: Instant) {
        let Some(Moving::Yapp(yapp)) = &mut self.moving else { return };
        let act = match action {
            Action::Send { octets } => return self.hand(octets),
            Action::Show { text } => return self.far_end_says(&text),
            Action::Finish { ended } => return self.yapp_finished(&ended),
            Action::Read { from, most } => {
                yapp.reads_from(from, now);
                yapp.wanted = Some((from, most));
                return self.read_on();
            }
            Action::Open { file } => return self.create(&file, now),
            Action::Write { block } => {
                yapp.wrote(block.octets().len());
                FileAct::Write { block }
            }
            Action::Close => FileAct::Close,
            Action::Remove => FileAct::Remove,
        };
        self.acts.push(Act::File(act));
    }

    fn create(&mut self, file: &Header, now: Instant) {
        let Some(Moving::Yapp(yapp)) = &mut self.moving else { return };
        match yapp.open(file, now) {
            Ok(path) => self.acts.push(Act::File(FileAct::Create { path })),
            Err(why) => self.yapp_file(FileEvent::Refused { why }, now),
        }
    }

    fn hand(&mut self, octets: Bytes) {
        if let State::Up(up) = &mut self.state {
            up.hand(&octets);
            self.acts.push(Act::Send { octets });
        }
    }

    fn far_end_says(&mut self, text: &Text) {
        self.notice(&format!("The far end says: {}", shown(text.octets())));
    }

    fn yapp_finished(&mut self, ended: &Ended) {
        let Some(Moving::Yapp(yapp)) = self.moving.take() else { return };
        if let Some(outcome) = yapp.outcome(ended) {
            self.notice(&outcome);
        }
        let rest = yapp.transfer.rest();
        let text = self.decoder.decode(&rest);
        self.lines.text(&text);
        if !rest.is_empty() {
            self.log(&rest);
        }
        self.send_held();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Need {
    Passed,
    Resent,
    Waiting,
    Below,
    Moving,
    State,
    Place,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) need: Need,
    pub(crate) text: String,
}

fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        hours => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

#[cfg(test)]
mod tests;
