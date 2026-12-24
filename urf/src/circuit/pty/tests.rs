// SPDX-License-Identifier: ISC

use std::io::{Read, Write};

use rustix::termios::{InputModes, LocalModes, OutputModes, tcgetattr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

fn size(slave: &OwnedFd) -> Size {
    let size = rustix::termios::tcgetwinsize(slave).unwrap();
    Size { columns: size.ws_col, rows: size.ws_row }
}

#[tokio::test]
async fn a_terminal_has_the_size_its_window_is_given() {
    let (master, slave) = open(Settings { signals: true, echo: true }).unwrap();
    assert_eq!(size(&slave), Size { columns: 0, rows: 0 });
    let window = master.window().unwrap();
    window.resize(Size { columns: 132, rows: 43 }).unwrap();
    assert_eq!(size(&slave), Size { columns: 132, rows: 43 });
}

const SEEN_BY_A_PROGRAM_IN_LINES: OutputModes = OutputModes::OPOST.union(OutputModes::ONLCR);

fn modes(settings: Settings) -> (bool, bool, bool, bool, bool) {
    let (_master, slave) = open(settings).unwrap();
    let termios = tcgetattr(&slave).unwrap();
    (
        termios.local_modes.contains(LocalModes::ICANON),
        termios.local_modes.contains(LocalModes::ECHO),
        termios.local_modes.contains(LocalModes::ISIG),
        termios.input_modes.contains(InputModes::ICRNL),
        termios.output_modes.contains(SEEN_BY_A_PROGRAM_IN_LINES),
    )
}

#[tokio::test]
async fn a_terminal_reads_lines_that_end_in_a_carriage_return_and_echoes_and_signals_when_told_to()
{
    assert_eq!(modes(Settings { signals: true, echo: true }), (true, true, true, true, true));
    assert_eq!(modes(Settings { signals: true, echo: false }), (true, false, true, true, true));
    assert_eq!(modes(Settings { signals: false, echo: false }), (true, false, false, true, true));
}

#[tokio::test]
async fn a_terminal_without_echo_carries_only_what_the_program_writes() {
    let (mut master, slave) = open(Settings { signals: true, echo: false }).unwrap();
    let mut program = std::fs::File::from(slave);
    master.write_all(b"KZ2X\r").await.unwrap();
    let mut line = [0; 16];
    let read = program.read(&mut line).unwrap();
    assert_eq!(&line[..read], b"KZ2X\n");
    program.write_all(b"hello\n").unwrap();
    let mut said = [0; 7];
    master.read_exact(&mut said).await.unwrap();
    assert_eq!(&said, b"hello\r\n");
    drop(program);
    assert_eq!(master.read(&mut said).await.unwrap(), 0);
}

#[tokio::test]
async fn a_terminal_with_echo_sends_a_line_back_as_it_is_typed() {
    let (mut master, _slave) = open(Settings { signals: true, echo: true }).unwrap();
    master.write_all(b"KZ2X\r").await.unwrap();
    let mut said = [0; 6];
    master.read_exact(&mut said).await.unwrap();
    assert_eq!(&said, b"KZ2X\r\n");
}
