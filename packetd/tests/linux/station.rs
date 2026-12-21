// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use urf::types::ax25::Frame;
use urf::wire::monitor::Observed;

use crate::support::{
    Axinetd, ChildGuard, LogDir, Packetd, ax25_frames, bins, log_dir, tail, watch,
};
use crate::vm::Guest;

pub const CALL: &str = "K1URF";
pub const PORT: &str = "linux";

const AXUDP_HOST: u16 = 10294;
const AXUDP_GUEST: u16 = 10193;

pub struct Linux {
    pub guest: Guest,
    pub sessions: String,
    pub runtime: Runtime,
    frames: Receiver<Observed>,
    dir: LogDir,
    _packetd: Packetd,
    _axinetd: ChildGuard,
}

impl Linux {
    pub fn start(guest: Guest) -> Self {
        let dir = log_dir();
        let bins = bins();
        let (axinetd, modem) = Axinetd::serving()
            .bind(AXUDP_HOST)
            .peer(PORT, AXUDP_GUEST)
            .start(&bins, &dir.join("axinetd.log"));
        let config = testkit::packetd::Station::new(CALL, &modem).port(PORT, PORT);
        let packetd = Packetd::start(&bins, &dir, "k1urf", &config);
        let sessions = packetd.sessions.url();
        let runtime = Runtime::new().unwrap();
        let frames = runtime.block_on(watch(&sessions));
        Self { guest, sessions, runtime, frames, dir, _packetd: packetd, _axinetd: axinetd }
    }

    pub fn frames(&mut self) -> Vec<Frame> {
        let mut seen = Vec::new();
        let frames = &mut self.frames;
        self.runtime.block_on(async {
            while let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_secs(2), frames.recv()).await
            {
                seen.push(frame);
            }
        });
        ax25_frames(&seen)
    }

    pub fn log(&self) -> String {
        format!("packetd:\n{}", tail(&self.dir.join("k1urf.log")))
    }
}
