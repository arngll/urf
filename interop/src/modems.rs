// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use testkit::packetd::{Address, Bins};
use testkit::{ChildGuard, socket_at};

use crate::guest::{Guest, Program};

pub const PATIENCE: Duration = Duration::from_secs(180);

const TIMBERWOLF_SOCKET: &str = "/tmp/urf/timberwolf.sock";
const AGW_PORT: u16 = 8000;

pub struct Modems {
    _forwards: [ChildGuard; 2],
    timberwolf: Program,
    direwolf: Program,
    modem: Address,
    agw: SocketAddr,
}

impl Modems {
    pub fn start(bins: &Bins, dir: &Path, channel: &str) -> Self {
        let guest = Guest::reset();
        guest.script("audio.sh", &[]);
        let timberwolf = timberwolf(&guest, bins, channel);
        let direwolf = direwolf(&guest);

        let socket = socket_at(dir, "timberwolf.sock");
        let to_timberwolf =
            guest.forward_socket(TIMBERWOLF_SOCKET, &socket, &dir.join("timberwolf-ssh.log"));
        let (to_agw, agw) = guest.forward_port(AGW_PORT, &dir.join("agw-ssh.log"));
        Self {
            _forwards: [to_timberwolf, to_agw],
            timberwolf,
            direwolf,
            modem: Address::Unix(socket),
            agw,
        }
    }

    pub fn timberwolf_at(&self) -> &Address {
        &self.modem
    }

    pub fn agw_at(&self) -> SocketAddr {
        self.agw
    }

    pub fn direwolf_printed(&self) -> String {
        self.direwolf.output()
    }

    pub fn log(&self) -> String {
        format!("direwolf:\n{}\ntimberwolf:\n{}", self.direwolf.output(), self.timberwolf.output())
    }
}

fn timberwolf(guest: &Guest, bins: &Bins, channel: &str) -> Program {
    let config = format!(
        r#"server {{
    listen {{
        unix "{TIMBERWOLF_SOCKET}"
    }}
}}

channel "{channel}" {{
    device "plughw:CARD=Loopback,DEV=0"
    sample-rate 48000
    modulation {{
        afsk1200
    }}
    framing "hdlc"
    tx-delay "300ms"
    tx-tail "100ms"
    persist 255
    slot-time "100ms"
}}
"#
    );
    let config = guest.write_file("timberwolf.kdl", &config);
    let installed = guest.install(&bins.bin("timberwolf"));
    let mut command = vec!["env", "RUST_LOG=info"];
    command.extend(installed.iter().map(String::as_str));
    command.extend(["--config", config.as_str()]);
    let timberwolf = guest.start("timberwolf", &command);
    timberwolf.wait_for("listening on");
    guest.run(&format!("sudo chmod a+rw {TIMBERWOLF_SOCKET}"));
    timberwolf
}

fn direwolf(guest: &Guest) -> Program {
    let config = format!(
        "ADEVICE plughw:Loopback,1,0\nARATE 48000\nACHANNELS 1\nCHANNEL 0\nMODEM 1200\nAGWPORT {AGW_PORT}\nKISSPORT 0\n"
    );
    let config = guest.write_file("direwolf.conf", &config);
    guest.start(
        "direwolf",
        &["stdbuf", "-oL", "direwolf", "-c", config.as_str(), "-t", "0", "-d", "c"],
    )
}
