// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use urf::monitor::wire::Observed;
use urf::monitor::{self, Frame};
use urf::packet::link::{Framing, Mode, Modulation};

use testkit::packetd::Bins;

use interop::guest::Guest;
use interop::modems::{self, Channel, Modems};
use interop::packetd::{
    Address, ChildGuard, LogDir, Packetd, Station, ax25_ui, bins, client_at, ipmodemd, log_dir,
    log_says, station, tail, watch,
};

pub const CALL: &str = "K1URF";
pub const PORT: &str = "linux";
pub const DIREWOLF_PORT: &str = "VM1LNX-8";

const AXUDP_HOST: u16 = 10294;
const AXUDP_GUEST: u16 = 10193;
const AFSK1200_HDLC: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
const QUIET: Duration = Duration::from_secs(2);
const LONGEST_DRAIN: Duration = Duration::from_secs(60);

pub fn axudp(bins: &Bins, dir: &Path) -> (ChildGuard, Address) {
    ipmodemd::Config::serving()
        .bind(AXUDP_HOST)
        .peer(PORT, "VM1LNX", AXUDP_GUEST)
        .start(bins, &dir.join("ipmodemd.log"))
}

fn ax25_frame(observed: Observed) -> Option<Frame> {
    match observed.frame {
        monitor::wire::Frame::Ax25(seen) => Some(seen.frame),
        monitor::wire::Frame::Arngll(_) => None,
        monitor::wire::Frame::Undecodable => {
            panic!("packetd's monitor could not decode a frame: {:02x?}", observed.octets)
        }
    }
}

enum Joined {
    OverAxudp(ChildGuard),
    OverAudio(Box<Modems>),
}

pub struct GuestAndPacketd {
    pub guest: Guest,
    pub client_socket: String,
    pub runtime: Runtime,
    frames: Receiver<Observed>,
    dir: LogDir,
    _packetd: Packetd,
    joined: Joined,
    patience: Duration,
}

impl GuestAndPacketd {
    pub fn start(guest: Guest, configured: impl FnOnce(Station) -> Station) -> Self {
        let dir = log_dir();
        let bins = bins();
        let (ipmodemd, modem) = axudp(&bins, &dir);
        let station = configured(Station::new(CALL, &modem).port(PORT, PORT));
        let patience = Duration::from_secs(60);
        Self::serving(guest, dir, &bins, &station, Joined::OverAxudp(ipmodemd), patience)
    }

    pub fn over_audio() -> Self {
        let dir = log_dir();
        let bins = bins();
        let channel = Channel { name: PORT, mode: AFSK1200_HDLC, direwolf_options: &["-p"] };
        let modems = Modems::start(&bins, &dir, &channel);
        let guest = modems.guest().clone();
        guest.script("attach.sh", &[&modems.kiss_terminal(), DIREWOLF_PORT]);
        let station = Station::new(CALL, modems.timberwolf_at()).port(PORT, PORT);
        Self::serving(
            guest,
            dir,
            &bins,
            &station,
            Joined::OverAudio(Box::new(modems)),
            modems::PATIENCE,
        )
    }

    fn serving(
        guest: Guest,
        dir: LogDir,
        bins: &Bins,
        station: &Station,
        joined: Joined,
        patience: Duration,
    ) -> Self {
        let packetd = Packetd::serving(bins, &dir, "k1urf", station);
        let client_socket = packetd.client.url();
        let runtime = Runtime::new().unwrap();
        let frames = runtime.block_on(watch(&client_socket));
        packetd.start_ports();
        Self { guest, client_socket, runtime, frames, dir, _packetd: packetd, joined, patience }
    }

    pub fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        let patience = self.patience;
        self.runtime
            .block_on(async { tokio::time::timeout(patience, future).await })
            .unwrap_or_else(|_| panic!("{what} did not finish within {patience:?}\n{}", self.log()))
    }

    pub fn packetd_sends_ui(&self, dst: &str, info: &'static [u8]) {
        let client = self.within("the registration", client_at(&self.client_socket));
        let sent = self.within("packetd's UI frame", client.send(ax25_ui(dst, CALL, PORT, info)));
        sent.expect("packetd takes the UI frame");
    }

    pub fn frames_until(&mut self, enough: impl Fn(&[Frame]) -> bool) -> Vec<Frame> {
        let patience = self.patience;
        let mut seen = Vec::new();
        let frames = &mut self.frames;
        let drained = self.runtime.block_on(async {
            tokio::time::timeout(patience, async {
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
        let packetd = format!("packetd:\n{}", tail(&self.dir.join("k1urf.log")));
        match &self.joined {
            Joined::OverAxudp(ipmodemd) => format!("{packetd}\nipmodemd:\n{}", ipmodemd.tail()),
            Joined::OverAudio(modems) => format!("{packetd}\n{}", modems.log()),
        }
    }
}
