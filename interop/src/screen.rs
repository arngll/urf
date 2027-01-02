// SPDX-License-Identifier: ISC

use std::process::ExitStatus;
use std::time::Duration;

use stationd_session::program::{Attached, Attachment};
use stationd_session::pty::{Master, Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::time::timeout;
use urf::circuit::Size;

const WITHIN: Duration = Duration::from_secs(60);

pub struct Screen {
    program: Child,
    terminal: Master,
    size: Size,
    written: Vec<u8>,
}

impl Screen {
    pub fn of(mut command: Command, size: Size) -> Self {
        let settings = Settings { signals: true, echo: true };
        let Attachment { ours, program } =
            Attachment::terminal(settings).expect("open a pseudo-terminal");
        let Attached::Terminal { master, window } = ours else {
            unreachable!("a terminal was asked for")
        };
        window.resize(size).expect("set the size of the terminal");
        program.attach(&mut command).expect("give the program its terminal");
        let program = command.kill_on_drop(true).spawn().expect("start the program");
        Self { program, terminal: master, size, written: Vec::new() }
    }

    pub async fn types(&mut self, text: &str) {
        self.terminal.write_all(text.as_bytes()).await.expect("type at the program");
    }

    pub async fn shows(&mut self, text: &str) -> Vec<String> {
        self.until(text, |rows| rows.iter().any(|row| row.contains(text))).await
    }

    pub async fn shows_at(&mut self, row: usize, text: &str) -> Vec<String> {
        self.until(text, |rows| rows[row] == text).await
    }

    async fn until(&mut self, text: &str, shown: impl Fn(&[String]) -> bool) -> Vec<String> {
        loop {
            let rows = rows(&self.written, self.size);
            if shown(&rows) {
                return rows;
            }
            let read = timeout(WITHIN, self.terminal.read_buf(&mut self.written)).await;
            let read = read.unwrap_or_else(|_| panic!("no {text:?} on the screen: {rows:#?}"));
            assert!(read.unwrap() > 0, "the program ended before {text:?}: {rows:#?}");
        }
    }

    pub async fn ends(mut self) -> ExitStatus {
        let ended = async {
            while self.terminal.read_buf(&mut self.written).await.unwrap() > 0 {}
            self.program.wait().await.unwrap()
        };
        timeout(WITHIN, ended).await.expect("the program ends in time")
    }
}

fn rows(written: &[u8], size: Size) -> Vec<String> {
    let blank = vec![vec![' '; size.columns.into()]; size.rows.into()];
    let (mut cells, mut row, mut column) = (blank.clone(), 0, 0);
    let written = String::from_utf8_lossy(written);
    let mut rest = written.chars();
    while let Some(ch) = rest.next() {
        if ch != '\x1b' {
            if let Some(cell) =
                cells.get_mut(row).and_then(|row: &mut Vec<char>| row.get_mut(column))
            {
                *cell = ch;
            }
            column += 1;
            continue;
        }
        if rest.next() != Some('[') {
            continue;
        }
        let mut parameters = String::new();
        let last = rest.find(|ch| {
            let last = ('@'..='~').contains(ch);
            if !last {
                parameters.push(*ch);
            }
            last
        });
        match last {
            Some('H') => {
                let (down, across) = parameters.split_once(';').unwrap_or(("1", "1"));
                row = down.parse::<usize>().unwrap() - 1;
                column = across.parse::<usize>().unwrap() - 1;
            }
            Some('J') => cells.clone_from(&blank),
            _ => {}
        }
    }
    cells.iter().map(|row| row.iter().collect::<String>().trim_end().to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_program_draws_is_read_back_as_rows() {
        let size = Size { columns: 8, rows: 3 };
        let drawn =
            b"\x1b[?1049h\x1b[2J\x1b[1;2Hlm\x1b[3;1H\xe2\x94\x80 vhf\x1b[0m\x1b[1;5H2\x1b[2";
        assert_eq!(rows(drawn, size), [" lm 2", "", "─ vhf"]);
        let cleared = b"\x1b[1;1Hlm\x1b[2J\x1b[2;1Hb";
        assert_eq!(rows(cleared, size), ["", "b", ""]);
    }
}
