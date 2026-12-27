// SPDX-License-Identifier: ISC

use std::time::Duration;

use testkit::polled;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use urf::monitor::Frame;
use urf::monitor::wire::Observed;
use urf::packet::calls::Ax25;
use urf::packet::link::Mode;

use crate::packetd::agw::Agw;
use crate::packetd::direwolf::logged;
use crate::packetd::frames::{modes, xids};
use crate::packetd::lossy::Lost;
use crate::packetd::media::{Joined, Medium, Programs};
use interop::packetd::{
    LONG_TIMERS, LogDir, Packetd, Station, Taken, ax25_dial, ax25_frames, ax25_listen, ax25_ui,
    bins, client_at, connected, listening, log_dir, watch,
};

pub const PACKETD: &str = "K1URF";
pub const DIREWOLF: &str = "DW1LNK";
pub const PORT: &str = "direwolf";

const QUIET: Duration = Duration::from_secs(5);

pub struct Pair {
    sessions: String,
    runtime: Runtime,
    pub agw: Agw,
    frames: Receiver<Observed>,
    seen: Vec<Observed>,
    _dir: LogDir,
    packetd: Packetd,
    programs: Programs,
    patience: Duration,
}

#[derive(Default)]
pub struct Setup {
    peers: String,
    neighbor: Option<String>,
    medium: Medium,
    port_lines: &'static str,
}

impl Setup {
    pub fn with_long_timers(mut self) -> Self {
        self.port_lines = LONG_TIMERS;
        self
    }

    pub fn direwolf_is(mut self, version: &str) -> Self {
        self.peers = format!("peers {{\n    \"{DIREWOLF}\" \"{version}\"\n}}");
        self
    }

    pub fn neighbor_option(mut self, option: &str) -> Self {
        self.neighbor = Some(format!(
            "port \"{PORT}\" {{\n    address \"{PACKETD}\"\n    neighbor \"{DIREWOLF}\" {{\n        options {{\n            {option}\n        }}\n    }}\n}}\n"
        ));
        self
    }

    pub fn losing(mut self, lost: Lost) -> Self {
        self.medium = Medium::Tnc { lost: Some(lost) };
        self
    }

    pub fn over_audio(mut self, mode: Mode) -> Self {
        self.medium = Medium::Audio(mode);
        self.port_lines = "max-frame-size 178";
        self
    }

    pub fn start(self) -> Pair {
        let dir = log_dir();
        let bins = bins();
        let Joined { modem, agw, patience, programs } = self.medium.join(&bins, &dir);

        let config = Station::new(PACKETD, &modem)
            .port_in(PORT, PORT, self.medium.mode(), self.port_lines)
            .block(&self.peers);
        let packetd = Packetd::start(&bins, &dir, "packetd", &config);
        let sessions = packetd.sessions.url();
        let runtime = Runtime::new().unwrap();
        let frames = runtime.block_on(watch(&sessions));
        if let Some(neighbor) = self.neighbor {
            packetd.apply(&bins, &dir, "neighbor", &neighbor);
        }
        Pair {
            sessions,
            runtime,
            agw,
            frames,
            seen: Vec::new(),
            _dir: dir,
            packetd,
            programs,
            patience,
        }
    }
}

impl Pair {
    pub fn packetd_calls(&mut self) -> Taken<Ax25> {
        let dial = ax25_dial(DIREWOLF, PACKETD, PORT);
        let call = self.within("packetd's call", connected(&self.sessions, dial));
        assert_eq!(self.agw.notice(), ('C', format!("*** CONNECTED To Station {PACKETD}")));
        call
    }

    pub fn direwolf_calls(&mut self) -> Taken<Ax25> {
        let listener = self.within("the bind", listening(&self.sessions, ax25_listen(PACKETD)));
        self.agw.call(DIREWOLF, PACKETD);
        let call = self.within("Direwolf's call", listener.accept());
        assert_eq!(self.agw.notice(), ('C', format!("*** CONNECTED With Station {PACKETD}")));
        call
    }

    pub fn packetd_sends_ui(&self, info: &'static [u8]) {
        let ui = ax25_ui(DIREWOLF, PACKETD, PORT, info);
        let client = self.within("the registration", client_at(&self.sessions));
        let sent = self.within("packetd's UI frame", client.send(ui));
        sent.expect("packetd takes the UI frame");
    }

    pub fn direwolf_prints(&self, header: &str) -> String {
        let printed = polled(self.patience, || {
            let printed = self.programs.direwolf_printed();
            let (whole_lines, _) = printed.rsplit_once('\n')?;
            let (_, text) = whole_lines.lines().find_map(|line| line.split_once(header))?;
            Some(text.to_owned())
        });
        printed.unwrap_or_else(|| panic!("Direwolf never printed {header:?}\n{}", self.log()))
    }

    pub fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        let patience = self.patience;
        self.runtime
            .block_on(async { tokio::time::timeout(patience, future).await })
            .unwrap_or_else(|_| panic!("{what} did not finish within {patience:?}\n{}", self.log()))
    }

    pub fn await_packetds_xid(&mut self) {
        self.await_frames("packetd's XID", |frames| !xids(frames, PACKETD).is_empty());
    }

    pub fn await_frames(&mut self, what: &str, came: impl Fn(&[Frame]) -> bool) -> Vec<Frame> {
        let patience = self.patience;
        let (seen, frames) = (&mut self.seen, &mut self.frames);
        let awaited = self.runtime.block_on(async {
            tokio::time::timeout(patience, async {
                while !came(&ax25_frames(seen)) {
                    seen.push(frames.recv().await.expect("packetd's monitor stays open"));
                }
            })
            .await
        });
        assert!(awaited.is_ok(), "{what} did not come within {patience:?}\n{}", self.log());
        ax25_frames(&self.seen)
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

    pub fn modes(&mut self) -> Vec<String> {
        self.frames();
        modes(&self.seen)
    }

    pub fn stop_timberwolf(&self) -> String {
        self.programs.stop_timberwolf()
    }

    pub fn log(&self) -> String {
        format!("{}\n{}", logged(&self.packetd.child), self.programs.log())
    }
}
