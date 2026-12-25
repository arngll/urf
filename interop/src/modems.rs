// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use testkit::packetd::{Address, Bins};
use testkit::{ChildGuard, socket_at};
use urf::packet::link::{Framing, Mode};

use crate::guest::{Guest, Program};

pub const PATIENCE: Duration = Duration::from_secs(180);

const TIMBERWOLF_SOCKET: &str = "/tmp/urf/timberwolf.sock";
const AGW_PORT: u16 = 8000;

pub struct Channel<'a> {
    pub name: &'a str,
    pub mode: Mode,
    pub direwolf_options: &'a [&'a str],
}

pub struct Modems {
    guest: Guest,
    _forwards: [ChildGuard; 2],
    timberwolf: Program,
    direwolf: Program,
    modem: Address,
    agw: SocketAddr,
}

impl Modems {
    pub fn start(bins: &Bins, dir: &Path, channel: &Channel<'_>) -> Self {
        let guest = Guest::reset();
        guest.script("audio.sh", &[]);
        let timberwolf = timberwolf(&guest, bins, channel);
        let direwolf = direwolf(&guest, channel);

        let socket = socket_at(dir, "timberwolf.sock");
        let to_timberwolf =
            guest.forward_socket(TIMBERWOLF_SOCKET, &socket, &dir.join("timberwolf-ssh.log"));
        let (to_agw, agw) = guest.forward_port(AGW_PORT, &dir.join("agw-ssh.log"));
        Self {
            guest,
            _forwards: [to_timberwolf, to_agw],
            timberwolf,
            direwolf,
            modem: Address::Unix(socket),
            agw,
        }
    }

    pub fn guest(&self) -> &Guest {
        &self.guest
    }

    pub fn kiss_terminal(&self) -> String {
        const AVAILABLE: &str = "Virtual KISS TNC is available on ";
        self.direwolf.wait_for(AVAILABLE);
        let printed = self.direwolf.output();
        let path = printed.lines().find_map(|line| line.split_once(AVAILABLE)?.1.split(' ').next());
        path.unwrap_or_else(|| panic!("Direwolf named no pseudo-terminal: {printed:?}")).to_owned()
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

    pub fn stop_timberwolf(&self) -> String {
        self.timberwolf.stop()
    }

    pub fn log(&self) -> String {
        format!("direwolf:\n{}\ntimberwolf:\n{}", self.direwolf.output(), self.timberwolf.output())
    }
}

fn timberwolf(guest: &Guest, bins: &Bins, channel: &Channel<'_>) -> Program {
    let name = channel.name;
    let modulation = channel.mode.modulation.to_string().to_lowercase();
    let framing = channel.mode.framing.to_string().to_lowercase();
    let fec_level_bit = match channel.mode.framing {
        Framing::Il2p | Framing::Il2pc => "    il2p-max-fec-bit #true\n",
        Framing::Hdlc | Framing::Fx25 | Framing::Ieee802154 => "",
    };
    let config = format!(
        r#"server {{
    listen {{
        unix "{TIMBERWOLF_SOCKET}"
    }}
}}

channel "{name}" {{
    device "plughw:CARD=Loopback,DEV=0"
    sample-rate 48000
    modulation {{
        {modulation}
    }}
    framing "{framing}"
{fec_level_bit}    tx-delay "300ms"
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

fn direwolf(guest: &Guest, channel: &Channel<'_>) -> Program {
    let Mode { modulation, framing } = channel.mode;
    let baud = modulation.baud_rate();
    let transmits = match framing {
        Framing::Fx25 => "FX25TX 1\n",
        Framing::Il2p => "IL2PTX 1\n",
        Framing::Hdlc => "",
        Framing::Il2pc | Framing::Ieee802154 => {
            panic!("no test has Direwolf send {}", channel.mode)
        }
    };
    let config = format!(
        "ADEVICE plughw:Loopback,1,0\nARATE 48000\nACHANNELS 1\nCHANNEL 0\nMODEM {baud}\n{transmits}AGWPORT {AGW_PORT}\nKISSPORT 0\n"
    );
    let config = guest.write_file("direwolf.conf", &config);
    let mut command =
        vec!["stdbuf", "-oL", "direwolf", "-c", config.as_str(), "-t", "0", "-d", "c"];
    command.extend(channel.direwolf_options);
    guest.start("direwolf", &command)
}
