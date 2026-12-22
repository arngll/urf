// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;
use testkit::process::env_path;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use urf::types::ax25::Frame;
use urf::wire::calls::Ax25;
use urf::wire::monitor::Observed;

use crate::agw::Agw;
use crate::frames::xids;
use crate::lossy::{self, Lost};
use crate::support::{
    Axinetd, ChildGuard, LogDir, Packetd, Station, Taken, ax25_dial, ax25_frames, ax25_listen,
    bins, connected, free_ports, listening, log_dir, spawn, tail, watch, write_file,
};

pub const PACKETD: &str = "K1URF";
pub const DIREWOLF: &str = "DW1LNK";
const PORT: &str = "direwolf";

const CHANNEL: u8 = 5;
const HIGHEST_AGW_PORT: u16 = 49_151;
const QUIET: Duration = Duration::from_secs(5);

pub struct Pair {
    sessions: String,
    runtime: Runtime,
    pub agw: Agw,
    frames: Receiver<Observed>,
    seen: Vec<Observed>,
    dir: LogDir,
    _root: TempDir,
    _packetd: Packetd,
    _direwolf: ChildGuard,
    _axinetd: ChildGuard,
}

#[derive(Default)]
pub struct Setup {
    peers: String,
    neighbor: Option<String>,
    lost: Option<Lost>,
}

impl Setup {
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
        self.lost = Some(lost);
        self
    }

    pub fn start(self) -> Pair {
        let dir = log_dir();
        let bins = bins();
        let (mut axinetd, modem) =
            Axinetd::serving().kiss_listen(PORT, 0).start(&bins, &dir.join("axinetd.log"));
        let kiss = axinetd.bound(&format!("channel.{PORT}"), Duration::from_secs(10)).port();
        let tnc = self.lost.map_or(kiss, |lost| lossy::between(kiss, lost));
        let (direwolf, root, agw) = direwolf(&dir, tnc);

        let config = Station::new(PACKETD, &modem).port(PORT, PORT).block(&self.peers);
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
            dir,
            _root: root,
            _packetd: packetd,
            _direwolf: direwolf,
            _axinetd: axinetd,
        }
    }
}

fn direwolf(dir: &Path, tnc: u16) -> (ChildGuard, TempDir, Agw) {
    let agw_port = agw_port();
    let [audio] = free_ports();
    let config = format!(
        "ADEVICE udp:{audio} null\nCHANNEL 0\nAGWPORT {agw_port}\nKISSPORT 0\nNCHANNEL {CHANNEL} 127.0.0.1 {tnc}\n"
    );
    let root = tempfile::Builder::new().prefix("direwolf-").tempdir_in("/tmp").unwrap();
    let config = write_file(root.path(), "direwolf.conf", &config);
    let child = spawn(
        &env_path("DIREWOLF_BIN"),
        &["-c", config.to_str().unwrap(), "-t", "0", "-d", "c"],
        &dir.join("direwolf.log"),
    );
    let mut agw = Agw::attach(testkit::connect(agw_port, Duration::from_secs(20)), CHANNEL);
    agw.register(DIREWOLF);
    (child, root, agw)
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

    pub fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        self.runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(60), future).await })
            .unwrap_or_else(|_| panic!("{what} did not finish within a minute\n{}", self.log()))
    }

    pub fn await_packetds_xid(&mut self) {
        let (seen, frames) = (&mut self.seen, &mut self.frames);
        let answered = self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), async {
                while xids(&ax25_frames(seen), PACKETD).is_empty() {
                    seen.push(frames.recv().await.expect("packetd's monitor stays open"));
                }
            })
            .await
        });
        assert!(answered.is_ok(), "packetd sent no XID within a minute\n{}", self.log());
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

    pub fn log(&self) -> String {
        let logs = ["packetd.log", "direwolf.log"];
        logs.map(|log| format!("{log}:\n{}", tail(&self.dir.join(log)))).join("\n")
    }
}

fn agw_port() -> u16 {
    loop {
        let [port] = free_ports();
        if port <= HIGHEST_AGW_PORT {
            return port;
        }
    }
}
