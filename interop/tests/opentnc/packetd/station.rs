// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::process::env_path;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use urf::monitor::Frame;
use urf::monitor::wire::{How, Observed};
use urf::packet::calls::Ax25;
use urf::packet::link::Mode;

use crate::packetd::console::Console;
use interop::frames::modes;
use interop::guest::{Guest, Program};
use interop::modems::{PATIENCE, Timberwolf};
use interop::packetd::{
    ChildGuard, LogDir, Packetd, Station, Taken, ax25_dial, ax25_frames, ax25_listen, bins,
    connected, listening, log_dir, watch,
};

pub const PACKETD: &str = "K1URF";
pub const OPENTNC: &str = "OT1NC";

const PORT: &str = "opentnc";
const CONSOLE_PORT: u16 = 7300;
const QUIET: Duration = Duration::from_secs(5);

pub struct Pair {
    client_socket: String,
    runtime: Runtime,
    pub console: Console,
    frames: Receiver<Observed>,
    seen: Vec<Observed>,
    _dir: LogDir,
    packetd: Packetd,
    timberwolf: Timberwolf,
    guest: Guest,
    _opentnc: Program,
    _forward: ChildGuard,
}

impl Pair {
    pub fn start(mode: Mode, settings: &[&str]) -> Self {
        let dir = log_dir();
        let bins = bins();
        let guest = Guest::reset();
        guest.script("audio.sh", &[]);
        let timberwolf = Timberwolf::start(&guest, &bins, &dir, PORT, mode);
        let opentnc = start_opentnc(&guest);
        let (forward, console_at) = guest.forward_port(CONSOLE_PORT, &dir.join("opentnc-ssh.log"));
        let mut console = Console::open(console_at);
        let own = format!("mycall {OPENTNC}");
        for command in ["mode expert", &own, "conok on"].iter().chain(settings) {
            console.command(command);
        }

        let config = Station::new(PACKETD, timberwolf.at()).port_in(PORT, PORT, mode, "");
        let packetd = Packetd::start(&bins, &dir, "packetd", &config);
        let client_socket = packetd.client.url();
        let runtime = Runtime::new().unwrap();
        let frames = runtime.block_on(watch(&client_socket));
        Self {
            client_socket,
            runtime,
            console,
            frames,
            seen: Vec::new(),
            _dir: dir,
            packetd,
            timberwolf,
            guest,
            _opentnc: opentnc,
            _forward: forward,
        }
    }

    pub fn packetd_calls(&self) -> Taken<Ax25> {
        let dial = ax25_dial(OPENTNC, PACKETD, PORT);
        self.within("packetd's call", connected(&self.client_socket, dial))
    }

    pub fn opentnc_calls(&mut self, command: &str) -> Taken<Ax25> {
        let listener =
            self.within("the bind", listening(&self.client_socket, ax25_listen(PACKETD)));
        self.console.type_line(command);
        self.within("OpenTNC's call", listener.accept())
    }

    pub fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        self.runtime
            .block_on(async { tokio::time::timeout(PATIENCE, future).await })
            .unwrap_or_else(|_| panic!("{what} did not finish within {PATIENCE:?}"))
    }

    pub fn frames(&mut self) -> Vec<Frame> {
        let (seen, frames) = (&mut self.seen, &mut self.frames);
        self.runtime.block_on(async {
            while let Ok(Some(observed)) = tokio::time::timeout(QUIET, frames.recv()).await {
                seen.push(observed);
            }
        });
        ax25_frames(&self.seen)
    }

    pub fn heard_in(&mut self, mode: Mode) -> Vec<Frame> {
        self.frames();
        let heard: Vec<Observed> = self
            .seen
            .iter()
            .filter(|observed| match observed.how {
                How::Received(reception) => reception.and_then(|heard| heard.mode) == Some(mode),
                How::Transmitted(_) => false,
            })
            .cloned()
            .collect();
        ax25_frames(&heard)
    }

    pub fn modes(&mut self) -> Vec<String> {
        self.frames();
        modes(&self.seen)
    }

    fn log(&mut self) -> String {
        let frames: Vec<String> = self
            .frames()
            .iter()
            .map(|f| format!("{}>{} {} {} octets", f.src, f.dst, f.control, f.info.len()))
            .collect();
        format!(
            "frames:\n{}\npacketd:\n{}\ntimberwolf:\n{}\nOpenTNC's console:\n{}\nOpenTNC:\n{}",
            frames.join("\n"),
            self.packetd.child.tail(),
            self.timberwolf.output(),
            self.console.read_all(),
            self.guest.run("tail -n 40 /tmp/urf/opentnc/log"),
        )
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.log());
        }
    }
}

fn start_opentnc(guest: &Guest) -> Program {
    let installed = guest.install(&env_path("OPENTNC_BIN"));
    let port = CONSOLE_PORT.to_string();
    let mut command =
        vec!["python3", "/home/ham/urf/opentnc.py", port.as_str(), "/tmp/urf/opentnc"];
    command.extend(installed.iter().map(String::as_str));
    guest.start("opentnc", &command)
}
