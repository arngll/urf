// SPDX-License-Identifier: ISC

use std::time::Duration;

use interop::frames::{Sent, between, sent, texts, unnumbered};
use interop::guest::{Guest, Program};
use interop::packetd::{
    Address, ChildGuard, LogDir, Packetd, Station, Taken, ax25_dial, ax25_frames, bins, client_at,
    connected, flexnet_destination, ipmodemd, log_dir, port_named, tail, watch,
};
use testkit::packetd::Bins;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use urf::flexnet::Addresses;
use urf::monitor::Frame;
use urf::monitor::wire::Observed;
use urf::packet::calls::Ax25;
use urf::station::testing::{id, who};
use urf::station::{Ssid, SsidRange};

const CALL: &str = "K1URF";
const HIGHEST_SSID: u8 = 5;
const USER: &str = "K2USR";
const PORT: &str = "axudp";
const AXUDP_HOST: u16 = 10294;
const AXUDP_GUEST: u16 = 10193;
const PATIENCE: Duration = Duration::from_secs(90);
const BETWEEN_LISTINGS: Duration = Duration::from_millis(200);

fn start_ipmodemd(bins: &Bins, dir: &LogDir, node: &str) -> (ChildGuard, Address) {
    let file = format!(
        "socket \"udp0\" bind udp \"127.0.0.1\" {AXUDP_HOST}\n\
         channel \"{PORT}\" {{\n    broadcast \"FLXNET\"\n    \
         route \"{node}\" udp \"udp0\" \"127.0.0.1\" {AXUDP_GUEST}\n}}\n"
    );
    ipmodemd::Config::start_with_file(bins, &dir.join("ipmodemd.log"), &file)
}

fn start_fluxnet(guest: &Guest, node: &str) -> Program {
    let config = format!(
        "mycall = \"{node}-15\"\n\n\
         [node]\ncall = \"{node}\"\nssid_lo = 0\nssid_hi = 3\n\n\
         [[port]]\nid = 0\ntype = \"axudp\"\nport = 10093\n\
         peers = [\"10.0.2.2:{AXUDP_HOST}\"]\ndigipeat = true\nnode_ssid = 0\nport_mode = \"a\"\n"
    );
    let config = guest.write_file("station.toml", &config);
    let fluxnet = guest.start_script("fluxnet", "fluxnet.sh", &[&config]);
    fluxnet.wait_for("FluxNet station starting");
    fluxnet
}

#[derive(Clone, Copy)]
enum Opens {
    AsPacketdDoesUnasked,
    WithSabm,
}

struct Joined {
    node: &'static str,
    runtime: Runtime,
    client_socket: String,
    frames: Receiver<Observed>,
    dir: LogDir,
    fluxnet: Program,
    _packetd: Packetd,
    _ipmodemd: ChildGuard,
}

impl Joined {
    fn start(node: &'static str, opens: Opens) -> Self {
        let guest = Guest::reset();
        let dir = log_dir();
        let bins = bins();
        let (ipmodemd, modem) = start_ipmodemd(&bins, &dir, node);
        let peers = match opens {
            Opens::AsPacketdDoesUnasked => String::new(),
            Opens::WithSabm => format!("peers {{\n    \"{node}\" \"v20\"\n}}\n"),
        };
        let station = Station::new(CALL, &modem)
            .port_with(PORT, PORT, "flexnet { find-neighbors #true; }")
            .block(&format!("flexnet {{}}\n{peers}"))
            .flexnet_node(HIGHEST_SSID);
        let packetd = Packetd::serving(&bins, &dir, "k1urf", &station);
        let client_socket = packetd.client.url();
        let runtime = Runtime::new().unwrap();
        let frames = runtime.block_on(watch(&client_socket));
        packetd.start_ports();
        let fluxnet = start_fluxnet(&guest, node);
        Self {
            node,
            runtime,
            client_socket,
            frames,
            dir,
            fluxnet,
            _packetd: packetd,
            _ipmodemd: ipmodemd,
        }
    }

    fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        self.runtime
            .block_on(async { tokio::time::timeout(PATIENCE, future).await })
            .unwrap_or_else(|_| panic!("{what} did not finish within {PATIENCE:?}\n{}", self.log()))
    }

    fn packetd_has_fluxnet_as_a_neighbor(&self) {
        let found = self.within("the joining", async {
            let client = client_at(&self.client_socket).await;
            flexnet_destination(&client, PATIENCE).await
        });
        let ssids = SsidRange::new(Ssid::S0, Ssid::S3).unwrap();
        let addresses = Addresses { callsign: who(self.node), ssids };
        assert_eq!(found.addresses, addresses, "{}", self.log());
        assert_eq!(found.neighbor, id(self.node));
        assert_eq!(found.port, port_named(PORT));
        assert!(!found.held_down);
    }

    fn fluxnet_lists_packetd_for_a_user(&self) -> String {
        self.within("FluxNet's listing of packetd's node", async {
            let dial = ax25_dial(self.node, USER, PORT);
            let mut user = connected::<Ax25>(&self.client_socket, dial).await;
            let banner = until_prompted(&mut user).await;
            let destinations = loop {
                user.say("N").await;
                let destinations = until_prompted(&mut user).await;
                if destinations.contains(CALL) {
                    break destinations;
                }
                tokio::time::sleep(BETWEEN_LISTINGS).await;
            };
            user.say("B").await;
            let farewell = String::from_utf8(user.read_to_end().await).unwrap();
            format!("{banner}{destinations}{farewell}")
        })
    }

    fn frames(&mut self) -> Vec<Frame> {
        let mut seen = Vec::new();
        while let Ok(observed) = self.frames.try_recv() {
            seen.push(observed);
        }
        ax25_frames(&seen)
    }

    fn log(&self) -> String {
        format!(
            "packetd:\n{}\nFluxNet:\n{}",
            tail(&self.dir.join("k1urf.log")),
            self.fluxnet.output()
        )
    }
}

async fn until_prompted(user: &mut Taken<Ax25>) -> String {
    let mut said = Vec::new();
    while !said.ends_with(b"=>") {
        said.extend(user.hear().await.expect("FluxNet's node keeps the user's link up"));
    }
    String::from_utf8(said).unwrap()
}

fn first_text(frames: &[Frame], from: &str, to: &str) -> String {
    texts(&sent(frames, Sent { from, to })).swap_remove(0)
}

#[test]
fn fluxnet_finds_packetd_by_its_announcement_and_places_the_link() {
    let mut joined = Joined::start("FX1NOD", Opens::WithSabm);
    joined.packetd_has_fluxnet_as_a_neighbor();
    let frames = joined.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, "FX1NOD"])),
        ["FX1NOD>K1URF SABM p", "K1URF>FX1NOD UA f"],
        "{}",
        joined.log()
    );
    assert_eq!(first_text(&frames, CALL, "FX1NOD"), "05   \r");
    assert_eq!(first_text(&frames, "FX1NOD", CALL), "03   \r");
    assert_eq!(
        joined.fluxnet_lists_packetd_for_a_user(),
        "[FluxNet node FX1NOD]  type HELP\r=>Destinations:\r  FX1NOD via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r"
    );
}

#[test]
fn packetd_finds_fluxnet_by_its_announcement_and_places_the_link() {
    let mut joined = Joined::start("N1FLX", Opens::WithSabm);
    joined.packetd_has_fluxnet_as_a_neighbor();
    let frames = joined.frames();
    assert_eq!(
        unnumbered(&between(&frames, [CALL, "N1FLX"])),
        ["K1URF>N1FLX SABM p", "N1FLX>K1URF UA f"],
        "{}",
        joined.log()
    );
    assert_eq!(first_text(&frames, CALL, "N1FLX"), "05   \r");
    assert_eq!(first_text(&frames, "N1FLX", CALL), "03   \r");
    assert_eq!(
        joined.fluxnet_lists_packetd_for_a_user(),
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r"
    );
}

#[test]
fn packetd_told_nothing_of_fluxnets_version_joins_once_its_xids_and_sabmes_go_unanswered() {
    let mut joined = Joined::start("N1FLX", Opens::AsPacketdDoesUnasked);
    joined.packetd_has_fluxnet_as_a_neighbor();
    let frames = joined.frames();
    let sabmes = ["K1URF>N1FLX SABME p"; 10];
    let opening =
        [&["K1URF>N1FLX XID p"; 2][..], &sabmes, &["K1URF>N1FLX SABM p", "N1FLX>K1URF UA f"]];
    assert_eq!(
        unnumbered(&between(&frames, [CALL, "N1FLX"])),
        opening.concat(),
        "{}",
        joined.log()
    );
}
