// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use urf::types::ax25::Frame;
use urf::wire::monitor::{self, Observed};

use testkit::packetd::Bins;

use crate::support::{
    Address, Axinetd, ChildGuard, LogDir, Packetd, Station, bins, log_dir, log_says, station, tail,
    watch,
};
use crate::vm::Guest;

pub const CALL: &str = "K1URF";
pub const PORT: &str = "linux";

const AXUDP_HOST: u16 = 10294;
const AXUDP_GUEST: u16 = 10193;
const QUIET: Duration = Duration::from_secs(2);
const LONGEST_DRAIN: Duration = Duration::from_secs(60);

pub fn axudp(bins: &Bins, dir: &Path) -> (ChildGuard, Address) {
    Axinetd::serving()
        .bind(AXUDP_HOST)
        .peer(PORT, AXUDP_GUEST)
        .start(bins, &dir.join("axinetd.log"))
}

fn ax25_frame(observed: Observed) -> Option<Frame> {
    match observed.frame {
        monitor::Frame::Ax25(seen) => Some(seen.frame),
        monitor::Frame::Arngll(_) => None,
        monitor::Frame::Undecodable(octets) => {
            panic!("packetd's monitor could not decode a frame: {octets:02x?}")
        }
    }
}

pub struct GuestAndPacketd {
    pub guest: Guest,
    pub sessions: String,
    pub runtime: Runtime,
    frames: Receiver<Observed>,
    dir: LogDir,
    _packetd: Packetd,
    _axinetd: ChildGuard,
}

impl GuestAndPacketd {
    pub fn start(guest: Guest, configured: impl FnOnce(Station) -> Station) -> Self {
        let dir = log_dir();
        let bins = bins();
        let (axinetd, modem) = axudp(&bins, &dir);
        let station = configured(Station::new(CALL, &modem).port(PORT, PORT));
        let packetd = Packetd::without_identity(&bins, &dir, "k1urf", &station);
        let sessions = packetd.sessions.url();
        let runtime = Runtime::new().unwrap();
        let frames = runtime.block_on(watch(&sessions));
        packetd.apply(&bins, &dir, "k1urf", &station.to_packetctl());
        Self { guest, sessions, runtime, frames, dir, _packetd: packetd, _axinetd: axinetd }
    }

    pub fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        self.runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(60), future).await })
            .unwrap_or_else(|_| panic!("{what} did not finish within a minute\n{}", self.log()))
    }

    pub fn frames_until(&mut self, enough: impl Fn(&[Frame]) -> bool) -> Vec<Frame> {
        let mut seen = Vec::new();
        let frames = &mut self.frames;
        let drained = self.runtime.block_on(async {
            tokio::time::timeout(LONGEST_DRAIN, async {
                while !enough(&seen) {
                    let observed = frames.recv().await.expect("packetd's monitor");
                    seen.extend(ax25_frame(observed));
                }
            })
            .await
        });
        assert!(drained.is_ok(), "the monitor never saw enough: {seen:?}\n{}", self.log());
        seen
    }

    pub fn frames(&mut self) -> Vec<Frame> {
        let mut seen = Vec::new();
        let frames = &mut self.frames;
        self.runtime.block_on(async {
            let latest = Instant::now() + LONGEST_DRAIN;
            let mut quiet_from = Instant::now() + QUIET;
            while let Ok(Some(observed)) =
                tokio::time::timeout_at(quiet_from.min(latest), frames.recv()).await
            {
                let frame = ax25_frame(observed);
                if frame.as_ref().is_some_and(|frame| frame.dst != station("NODES")) {
                    quiet_from = Instant::now() + QUIET;
                }
                seen.extend(frame);
            }
        });
        seen
    }

    pub fn log_says(&self, line: &str) -> bool {
        log_says(&self.dir.join("k1urf.log"), line, Duration::from_secs(5))
    }

    pub fn log(&self) -> String {
        format!("packetd:\n{}", tail(&self.dir.join("k1urf.log")))
    }
}
