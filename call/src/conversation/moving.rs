// SPDX-License-Identifier: ISC

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use urf::yapp::packet::{BlockLength, Header, Name, Text};
use urf::yapp::{Action, Ended, Transfer};

use crate::text::shown;

#[derive(Debug)]
pub(crate) enum Moving {
    Text(TextFile),
    Yapp(Yapp),
}

#[derive(Debug)]
pub(crate) struct TextFile {
    pub(crate) name: String,
    pub(crate) reading: bool,
    pub(crate) lines: u64,
    unfinished: Vec<u8>,
    after_return: bool,
}

impl TextFile {
    pub(crate) fn new(path: &Path) -> Self {
        Self {
            name: file_name(path),
            reading: false,
            lines: 0,
            unfinished: Vec::new(),
            after_return: false,
        }
    }

    pub(crate) fn lines_of(&mut self, octets: &[u8]) -> Vec<Vec<u8>> {
        let mut lines = Vec::new();
        for octet in octets {
            let after_return = std::mem::replace(&mut self.after_return, *octet == b'\r');
            match octet {
                b'\n' if after_return => {}
                b'\r' | b'\n' => lines.push(std::mem::take(&mut self.unfinished)),
                octet => self.unfinished.push(*octet),
            }
        }
        self.lines += lines.len() as u64;
        lines
    }

    pub(crate) fn last_line(&mut self) -> Option<Vec<u8>> {
        let last = std::mem::take(&mut self.unfinished);
        self.lines += u64::from(!last.is_empty());
        Some(last).filter(|last| !last.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Sending,
    Receiving,
}

#[derive(Debug)]
pub(crate) struct Yapp {
    pub(crate) transfer: Transfer,
    pub(crate) wanted: Option<(u64, BlockLength)>,
    way: Way,
    under: Option<PathBuf>,
    file: Option<Current>,
    files: u64,
}

#[derive(Debug)]
struct Current {
    name: String,
    size: u64,
    moved: u64,
    began: Option<Began>,
}

#[derive(Debug, Clone, Copy)]
struct Began {
    from: u64,
    at: Instant,
}

impl Current {
    fn new(name: String, size: u64) -> Self {
        Self { name, size, moved: 0, began: None }
    }

    fn rate(&self, passed: u64, now: Instant) -> u64 {
        self.began.map_or(0, |began| {
            let seconds = now.saturating_duration_since(began.at).as_secs().max(1);
            passed.saturating_sub(began.from) / seconds
        })
    }
}

impl Yapp {
    pub(crate) fn send(header: Header, now: Instant) -> (Self, Vec<Action>) {
        let file = Current::new(shown(header.name.octets()), header.size);
        let (transfer, actions) = Transfer::send(header, now);
        let yapp = Self {
            transfer,
            wanted: None,
            way: Way::Sending,
            under: None,
            file: Some(file),
            files: 0,
        };
        (yapp, actions)
    }

    pub(crate) fn receive(under: Option<PathBuf>, now: Instant) -> Self {
        Self {
            transfer: Transfer::receive(now),
            wanted: None,
            way: Way::Receiving,
            under,
            file: None,
            files: 0,
        }
    }

    pub(crate) fn open(&mut self, file: &Header, now: Instant) -> Result<PathBuf, Text> {
        let path = self.under.take().map_or_else(|| local_name(&file.name), Ok)?;
        let began = Some(Began { from: 0, at: now });
        self.file = Some(Current { began, ..Current::new(file_name(&path), file.size) });
        Ok(path)
    }

    pub(crate) fn reads_from(&mut self, at: u64, now: Instant) {
        if let Some(file) = &mut self.file {
            file.began.get_or_insert(Began { from: at, at: now });
            file.moved = at;
        }
    }

    pub(crate) fn wrote(&mut self, octets: usize) {
        if let Some(file) = &mut self.file {
            file.moved += octets as u64;
        }
    }

    pub(crate) fn closed(&mut self) -> Option<String> {
        self.files += 1;
        let file = self.file.take()?;
        Some(format!("{} was received: {}.", file.name, count_of(file.moved, "octet")))
    }

    pub(crate) fn progress(&self, waiting: u64, now: Instant) -> String {
        let Some(file) = &self.file else { return "waiting for a file".to_owned() };
        let waiting = if self.way == Way::Sending { waiting } else { 0 };
        let passed = file.moved.saturating_sub(waiting);
        format!(
            "{}: {} of {}, {} a second",
            file.name,
            grouped(passed),
            grouped(file.size),
            grouped(file.rate(passed, now))
        )
    }

    pub(crate) fn when_the_call_ends(&self) -> String {
        let name = self.file.as_ref().map_or("The file", |file| &file.name);
        format!("{name} was not {}: the call ended.", self.done())
    }

    fn done(&self) -> &'static str {
        match self.way {
            Way::Sending => "sent",
            Way::Receiving => "received",
        }
    }

    fn completed(&self, name: &str) -> Option<String> {
        match (self.way, self.files) {
            (Way::Sending, _) => Some(format!("{name} was sent.")),
            (Way::Receiving, 0) => Some("The far end had no file to send.".to_owned()),
            (Way::Receiving, _) => None,
        }
    }

    pub(crate) fn outcome(&self, ended: &Ended) -> Option<String> {
        let name = self.file.as_ref().map_or("The file", |file| &file.name);
        let done = self.done();
        Some(match ended {
            Ended::Complete => return self.completed(name),
            Ended::FarEndNotReady { why } => {
                format!("{name} was not {done}: the far end is not ready{}.", reason(why))
            }
            Ended::NotReady { why } => format!("{name} was not {done}{}.", reason(why)),
            Ended::FarEndCanceled { why } => {
                format!("{name} was not {done}: the far end canceled it{}.", reason(why))
            }
            Ended::Canceled { why, confirmed: true } => {
                format!("{name} was not {done}: {why}.")
            }
            Ended::Canceled { why, confirmed: false } => {
                format!("{name} was not {done}: {why}.  The far end did not confirm the cancel.")
            }
        })
    }
}

fn reason(why: &Text) -> String {
    match shown(why.octets()).trim() {
        "" => String::new(),
        why => format!(": {}", why.trim_end_matches('.')),
    }
}

fn file_name(path: &Path) -> String {
    shown(path.file_name().unwrap_or(path.as_os_str()).as_bytes())
}

fn local_name(name: &Name) -> Result<PathBuf, Text> {
    let last = name.last_component();
    let refused = |why: &str| Err(Text::new(format!("the name {why}")));
    match last.first() {
        None => refused("is empty"),
        Some(b'.') => refused("begins with a dot"),
        Some(_) if last.iter().any(u8::is_ascii_control) => refused("has a control character"),
        Some(_) => Ok(PathBuf::from(OsStr::from_bytes(last))),
    }
}

pub(crate) fn count_of(number: u64, what: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{} {what}{plural}", grouped(number))
}

pub(crate) fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let first = (digits.len() - 1) % 3 + 1;
    let (start, rest) = digits.split_at(first);
    let groups = rest.as_bytes().chunks(3).map(|group| String::from_utf8_lossy(group));
    groups.fold(start.to_owned(), |number, group| number + "," + &group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_written_in_groups_of_three() {
        for (number, text) in
            [(0, "0"), (999, "999"), (1000, "1,000"), (3480, "3,480"), (12_345_678, "12,345,678")]
        {
            assert_eq!(grouped(number), text);
        }
    }

    #[test]
    fn a_text_file_is_divided_at_any_end_of_line_wherever_it_was_read() {
        let mut file = TextFile::new(Path::new("README"));
        assert_eq!(file.lines_of(b"one\ntwo\r"), [b"one".to_vec(), b"two".to_vec()]);
        assert_eq!(file.lines_of(b"\nthr"), Vec::<Vec<u8>>::new());
        assert_eq!(file.lines_of(b"ee\n\nlast"), [b"three".to_vec(), b"".to_vec()]);
        assert_eq!(file.last_line(), Some(b"last".to_vec()));
        assert_eq!(file.last_line(), None);
        assert_eq!(file.lines, 5);
    }

    #[test]
    fn a_name_from_the_far_station_is_its_last_component_and_may_be_refused() {
        let local = |name: &[u8]| local_name(&Name::new(name).unwrap());
        assert_eq!(local(b"A.ZIP"), Ok(PathBuf::from("A.ZIP")));
        assert_eq!(local(b"/etc/passwd"), Ok(PathBuf::from("passwd")));
        assert_eq!(local(b"C:\\BBS\\A.ZIP"), Ok(PathBuf::from("A.ZIP")));
        assert_eq!(local(b"files/"), Err(Text::new("the name is empty")));
        assert_eq!(local(b"../.profile"), Err(Text::new("the name begins with a dot")));
        assert_eq!(local(b"A\x1b.ZIP"), Err(Text::new("the name has a control character")));
    }
}
