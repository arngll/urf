// SPDX-License-Identifier: ISC

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use urf::packet::calls::HandedCall;
use urf::packet::double::example::{
    ax25_caller, ax25_established, handed_ax25, handed_netrom, handed_rose, netrom_caller,
    netrom_established, rose_caller, rose_established,
};
use urf::packet::double::{self, Double, Recorder};

const WITHIN: Duration = Duration::from_secs(20);
const TERMINAL: &[&str] = &["pty"];
const SOCKET: &[&str] = &["socket"];

struct Term {
    packetd: Recorder,
    child: Child,
    _runtime: tokio::runtime::Runtime,
    _station: UnixStream,
    _config: tempfile::TempDir,
}

impl Term {
    fn started(call: Option<HandedCall>, attach: &[&str], program: &[&str]) -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (double, packetd) = Double::recording();
        packetd.circuits_as(Some(ax25_established()));
        packetd.netrom_circuits_as(Some(netrom_established()));
        packetd.rose_circuits_as(Some(rose_established()));
        let connection = {
            let _runtime = runtime.enter();
            double::connection(double, call)
        };
        let (station, passed) = UnixStream::pair().unwrap();
        let config = tempfile::tempdir().unwrap();
        let station_kdl = config.path().join("station.kdl");
        std::fs::write(
            &station_kdl,
            "station { id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\n",
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_term"));
        command
            .args(attach)
            .arg("--")
            .args(program)
            .env("URF_REMOTE_USER", "W1AW-5")
            .env("URF_HANDED", "true")
            .env("URF_CONFIG", station_kdl)
            .env_remove("URF_TERMINAL")
            .stdin(Stdio::from(connection))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        urf::stationd::pass(passed.into(), &mut command).unwrap();
        let child = command.spawn().unwrap();
        Self { packetd, child, _runtime: runtime, _station: station, _config: config }
    }

    fn running(attach: &[&str], script: &str) -> Self {
        Self::started(Some(handed_ax25(ax25_caller())), attach, &["/bin/sh", "-c", script])
    }

    fn sends(&self, expected: &[u8]) {
        let deadline = Instant::now() + WITHIN;
        loop {
            let sent = self.packetd.written(0).concat();
            if sent.len() >= expected.len() {
                assert_eq!(sent.escape_ascii().to_string(), expected.escape_ascii().to_string());
                return;
            }
            assert!(Instant::now() < deadline, "only {:?}", sent.escape_ascii().to_string());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn sends_write(&self, number: usize, expected: &[u8]) {
        let deadline = Instant::now() + WITHIN;
        while self.packetd.written(0).len() <= number {
            assert!(Instant::now() < deadline, "no write {number}");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.packetd.written(0)[number], expected);
    }

    fn hears(&self, typed: &'static [u8]) {
        self.packetd.send_on(0, bytes::Bytes::from_static(typed));
    }

    fn ended(mut self) -> (ExitStatus, String, String) {
        let deadline = Instant::now() + WITHIN;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "term did not end");
            std::thread::sleep(Duration::from_millis(50));
        };
        let (mut out, mut err) = (String::new(), String::new());
        self.child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        self.child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        (status, out, err)
    }

    fn succeeds(self) {
        let (status, out, err) = self.ended();
        assert!(status.success(), "{status:?}");
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_program_on_a_terminal_converses_with_the_caller_and_its_exit_disconnects_the_call() {
    for call in
        [handed_ax25(ax25_caller()), handed_netrom(netrom_caller()), handed_rose(rose_caller())]
    {
        let script = "printf 'name? '; read name; echo \"hello $name\"";
        let term = Term::started(Some(call), TERMINAL, &["/bin/sh", "-c", script]);
        term.sends(b"name? ");
        assert_eq!(term.packetd.answers().len(), 1);
        term.hears(b"KZ2X\r");
        term.sends(b"name? hello KZ2X\r\n");
        let packetd = term.packetd.clone();
        term.succeeds();
        assert_eq!(packetd.written(0).concat(), b"name? hello KZ2X\r\n");
        assert_eq!(packetd.disconnects(0), 1);
    }
}

#[test]
fn a_program_on_a_socket_is_sent_the_callers_bytes_and_its_own_reach_the_caller_unchanged() {
    let term = Term::running(SOCKET, "printf '\\001\\n'; head -c 6");
    term.sends(b"\x01\n");
    term.hears(b"\x00\r\n\xff\x03\r");
    term.sends(b"\x01\n\x00\r\n\xff\x03\r");
    let packetd = term.packetd.clone();
    term.succeeds();
    assert_eq!(packetd.disconnects(0), 1);
}

#[test]
fn a_programs_output_is_sent_as_it_comes_with_no_wait_for_more() {
    for (attach, enter) in [(TERMINAL, b"\r"), (SOCKET, b"\n")] {
        let script = "stty -onlcr 2>/dev/null; for n in 1 2 3; do echo line $n; read next; done";
        let term = Term::running(attach, script);
        for (heard, written) in [&b"line 1\n"[..], b"line 2\n", b"line 3\n"].iter().enumerate() {
            term.sends_write(heard, written);
            term.hears(enter);
        }
        term.succeeds();
    }
}

#[test]
fn a_program_that_writes_more_than_a_packet_has_it_cut_by_packetd_and_not_by_term() {
    let term = Term::running(SOCKET, "head -c 1000 /dev/zero; read line");
    term.sends(&[0; 1000]);
    assert_eq!(term.packetd.written(0), [vec![0; 1000]]);
    term.hears(b"\n");
    term.succeeds();
}

#[test]
fn an_interrupt_from_the_caller_stops_a_program_unless_its_terminal_makes_no_signals() {
    let script = "printf ready; read line; printf '%s' \"$line\" | od -An -tx1 | tr -d ' '";
    let term = Term::running(TERMINAL, script);
    term.sends(b"ready");
    term.hears(b"\x03");
    let packetd = term.packetd.clone();
    term.succeeds();
    assert_eq!((packetd.written(0).concat(), packetd.disconnects(0)), (b"ready".to_vec(), 1));

    let term = Term::running(&["pty", "--no-signals"], script);
    term.sends(b"ready");
    term.hears(b"\x03\r");
    term.sends(b"ready03\r\n");
    term.succeeds();
}

#[test]
fn a_program_has_its_callers_environment_and_the_station_socket_and_is_told_of_the_far_end() {
    let script = "echo \"${URF_TERMINAL-unset} ${URF_HANDED-unset} $URF_REMOTE_USER\"
        (: >&3) 2>/dev/null && echo station";
    let term = Term::running(TERMINAL, script);
    term.sends(b"input=line echo=far unset W1AW-5\r\nstation\r\n");
    term.succeeds();
    let term = Term::running(SOCKET, script);
    term.sends(b"unset unset W1AW-5\nstation\n");
    term.succeeds();
}

fn written_in(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_caller_that_disconnects_hangs_up_the_programs_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let said = dir.path().join("said");
    let script = format!(
        "trap 'echo hung up > {}; exit' HUP; printf ready; read line; sleep 5",
        said.display()
    );
    let term = Term::running(TERMINAL, &script);
    term.sends(b"ready");
    term.packetd.close(0);
    term.succeeds();
    assert_eq!(written_in(&said), "hung up\n");
}

#[test]
fn a_caller_that_disconnects_ends_the_input_of_a_program_on_a_socket() {
    let dir = tempfile::tempdir().unwrap();
    let said = dir.path().join("said");
    let term = Term::running(SOCKET, &format!("printf ready; cat > {}", said.display()));
    term.sends(b"ready");
    term.hears(b"73");
    term.packetd.close(0);
    term.succeeds();
    assert_eq!(written_in(&said), "73");
}

#[test]
fn a_program_that_ignores_the_hang_up_is_killed_and_term_ends_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let deaf = |attach: &[&str]| {
        let said = dir.path().join(attach[0]);
        let script = format!(
            "trap '' HUP TERM; echo $$ > {}; printf ready; while :; do sleep 0.1; done",
            said.display()
        );
        let term = Term::running(attach, &script);
        term.sends(b"ready");
        term.packetd.close(0);
        (term, said)
    };
    for (term, said) in [TERMINAL, SOCKET].map(deaf) {
        term.succeeds();
        let pid = written_in(&said);
        assert!(!Path::new("/proc").join(pid.trim()).exists(), "{pid} still runs");
    }
}

#[test]
fn a_process_the_program_leaves_behind_does_not_keep_the_call() {
    let term = Term::running(SOCKET, "sleep 30 & echo bye");
    term.sends(b"bye\n");
    let packetd = term.packetd.clone();
    term.succeeds();
    assert_eq!(packetd.disconnects(0), 1);
}

#[test]
fn a_program_that_cannot_be_run_ends_the_call_and_is_an_error_term_reports() {
    let call = Some(handed_ax25(ax25_caller()));
    let term = Term::started(call, TERMINAL, &["/nonexistent/wx"]);
    let packetd = term.packetd.clone();
    let (status, out, err) = term.ended();
    assert_eq!(status.code(), Some(1));
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("", "Error: cannot run /nonexistent/wx: No such file or directory (os error 2)\n")
    );
    assert_eq!((packetd.written(0), packetd.disconnects(0)), (vec![], 1));
}

#[test]
fn a_descriptor_that_carries_no_call_is_an_error_term_reports() {
    let (status, out, err) = Term::started(None, TERMINAL, &["/bin/true"]).ended();
    assert_eq!(status.code(), Some(1));
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("", "Error: packetd's answer does not parse: handed: is absent\n")
    );
}
