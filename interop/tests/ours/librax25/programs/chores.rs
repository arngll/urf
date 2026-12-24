// SPDX-License-Identifier: ISC

use std::path::Path;

use rax25_testkit::program::Linking;

use crate::librax25::programs::SOURCES;

const DAEMONS: &str = "\
the program that called it: exit status 0
daemon_start(0): 1
  session: its own
  directory: /
  mask: 000
  descriptor 0: the same file
  descriptor 1: the same file
  descriptor 2: the same file
  SIGTTOU: ignored
  SIGTTIN: ignored
  SIGTSTP: ignored
  SIGCHLD: default
the program that called it: exit status 0
daemon_start(1): 1
  session: its own
  directory: /
  mask: 000
  descriptor 0: the same file
  descriptor 1: the same file
  descriptor 2: the same file
  SIGTTOU: ignored
  SIGTTIN: ignored
  SIGTSTP: ignored
  SIGCHLD: ignored
";

const SERIAL: &str = "\
tty_raw with handshaking: 1
  ICANON clear ECHO clear ISIG clear
  ICRNL clear IXON clear OPOST clear
  CS8 set PARENB clear CREAD set CLOCAL set CRTSCTS set
  VMIN 1 VTIME 0
tty_raw without: 1
  ICANON clear ECHO clear ISIG clear
  ICRNL clear IXON clear OPOST clear
  CS8 set PARENB clear CREAD set CLOCAL set CRTSCTS clear
  VMIN 1 VTIME 0
tty_speed 9600: 1
  output as asked input as asked
tty_speed 115200: 1
  output as asked input as asked
tty_speed 0: 0
tty_speed -9600: 0
  output as asked input as asked
a pipe: tty_raw 0 tty_speed 0
no descriptor: tty_raw 0 tty_speed 0
a free line: tty_is_locked 0 tty_unlock 0
null: tty_is_locked 0 tty_lock 0 tty_unlock 0
";

fn printed(source: &str) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    SOURCES.build(source, Linking::Linked).start(&missing, &[]).output()
}

fn loop_port(content: &str) -> String {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("lsockemud.sock");
    let file = directory.path().join("ax25common.conf");
    std::fs::write(&file, content).unwrap();
    SOURCES
        .build("loop_port.c", Linking::Linked)
        .start_with_ports(&missing, Path::new(&file))
        .output()
}

#[test]
fn daemon_start_returns_1_in_a_process_with_its_own_session_and_the_callers_descriptors() {
    assert_eq!(printed("daemon.c"), DAEMONS);
}

#[test]
fn daemon_start_flushes_the_callers_streams_and_the_new_process_writes_the_same_text_again() {
    assert_eq!(
        printed("daemon_output.c"),
        "written before daemon_start\nwritten before daemon_start\n"
    );
}

#[test]
fn a_serial_line_is_made_raw_and_given_a_speed() {
    assert_eq!(printed("serial.c"), SERIAL);
}

#[test]
fn the_loop_port_is_read_from_ax25common_conf_and_a_missing_file_leaves_the_defaults() {
    let content = "loop socket /run/loop.sock\nloop tcp 8300\nloop group ham\nloop mode 0750\n";
    assert_eq!(
        loop_port(content),
        "ax25common_default_config: in the directory named\n\
         ax25common_config_load: 0\n  \
         socket \"/run/loop.sock\" tcp 1 port 8300 group 1 \"ham\" mode 750\n\
         ax25common_config_load: 0\n  \
         socket \"/var/run/ax25/sockets/ax25netd.sock\" tcp 0 port 8200 group 2 \"\" mode 1775\n\
         ax25common_config_load: -1\n  \
         config: untouched\n\
         no structure: -1\n"
    );
}

#[test]
fn a_line_that_cannot_be_read_fails_the_load_and_writes_nothing() {
    assert_eq!(
        loop_port("loop tcp 8300\nloop tcp many\n"),
        "ax25common_default_config: in the directory named\n\
         ax25common_config_load: -1\n  \
         config: untouched\n\
         ax25common_config_load: 0\n  \
         socket \"/var/run/ax25/sockets/ax25netd.sock\" tcp 0 port 8200 group 2 \"\" mode 1775\n\
         ax25common_config_load: -1\n  \
         config: untouched\n\
         no structure: -1\n"
    );
}
