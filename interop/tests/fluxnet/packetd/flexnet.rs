// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use interop::frames::{Sent, between, sent, texts, unnumbered, unnumbered_with_paths};
use interop::guest::{Guest, Program};
use interop::packetd::{
    Address, ChildGuard, LogDir, Packetd, Station, Taken, ax25_dial, ax25_frames, ax25_listen,
    ax25_ui, bins, client_at, connected, flexnet_destinations, ipmodemd, listening, log_dir,
    port_named, station, tail, watch,
};
use testkit::packetd::Bins;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use urf::ax25;
use urf::flexnet::Addresses;
use urf::flexnet::wire::Destination;
use urf::monitor::Frame;
use urf::monitor::wire::Observed;
use urf::packet::calls::Ax25;
use urf::station::testing::{id, who};
use urf::station::{Ssid, SsidRange};
use urf_protocol::ax25::Pid;

const HIGHEST_SSID: u8 = 5;
const USER: &str = "K2USR";
const PORT: &str = "axudp";
const AXUDP_GUEST: u16 = 10193;
const PATIENCE: Duration = Duration::from_secs(180);
const BETWEEN_LISTINGS: Duration = Duration::from_millis(200);

type Call = (ax25::wire::Name, ax25::wire::Dial);

fn by_the_table((from, dial): Call) -> Call {
    (from, ax25::wire::Dial { port: None, ..dial })
}

struct Route {
    to: &'static str,
    udp: u16,
}

const TO_N1FLX: Route = Route { to: "N1FLX", udp: AXUDP_GUEST };

enum Neighbors {
    Found,
    Configured(&'static [&'static str]),
}

struct Ours {
    call: &'static str,
    udp: u16,
    flexnet: &'static str,
    told_speak_v20: &'static [&'static str],
    routes: &'static [Route],
    neighbors: Neighbors,
}

const K1URF: Ours = Ours {
    call: "K1URF",
    udp: 10294,
    flexnet: "flexnet {}",
    told_speak_v20: &["N1FLX"],
    routes: &[TO_N1FLX],
    neighbors: Neighbors::Found,
};

impl Ours {
    fn log_name(&self) -> String {
        format!("{}.log", self.call.to_lowercase())
    }

    fn hears_fluxnet(&self) -> bool {
        self.routes.iter().any(|route| route.udp == AXUDP_GUEST)
    }

    fn is_found(&self) -> bool {
        matches!(self.neighbors, Neighbors::Found)
    }
}

fn start_ipmodemd(bins: &Bins, dir: &LogDir, ours: &Ours) -> (ChildGuard, Address) {
    let routes: String = ours
        .routes
        .iter()
        .map(|Route { to, udp }| format!("    route \"{to}\" udp \"udp0\" \"127.0.0.1\" {udp}\n"))
        .collect();
    let file = format!(
        "socket \"udp0\" bind udp \"127.0.0.1\" {}\n\
         channel \"{PORT}\" {{\n    broadcast \"FLXNET\"\n{routes}}}\n",
        ours.udp
    );
    let log = dir.join(format!("ipmodemd-for-{}", ours.log_name()));
    ipmodemd::Config::start_with_file(bins, &log, &file)
}

fn start_fluxnet(guest: &Guest, node: &str, ours: &[Ours]) -> Program {
    let heard: Vec<&Ours> = ours.iter().filter(|ours| ours.hears_fluxnet()).collect();
    let peers: Vec<String> =
        heard.iter().map(|ours| format!("\"10.0.2.2:{}\"", ours.udp)).collect();
    let neighbors: Vec<String> = heard
        .iter()
        .filter(|ours| !ours.is_found())
        .map(|ours| format!("{{call = \"{}\", ssid_hi = {HIGHEST_SSID}}}", ours.call))
        .collect();
    let port_mode = if heard.iter().any(|ours| ours.is_found()) { "a" } else { "" };
    let config = format!(
        "mycall = \"{node}-15\"\n\n\
         [node]\ncall = \"{node}\"\nssid_lo = 0\nssid_hi = 3\n\n\
         [[port]]\nid = 0\ntype = \"axudp\"\nport = 10093\n\
         peers = [{}]\ndigipeat = true\nnode_ssid = 0\nport_mode = \"{port_mode}\"\n\
         neighbors = [{}]\n",
        peers.join(", "),
        neighbors.join(", ")
    );
    let config = guest.write_file("station.toml", &config);
    let fluxnet = guest.start_script("fluxnet", "fluxnet.sh", &[&config]);
    fluxnet.wait_for("FluxNet station starting");
    fluxnet
}

struct Node {
    client_socket: String,
    monitor: Receiver<Observed>,
    seen: Vec<Observed>,
    _packetd: Packetd,
    _ipmodemd: ChildGuard,
}

impl Node {
    fn start(runtime: &Runtime, bins: &Bins, dir: &LogDir, ours: &Ours) -> Self {
        let (ipmodemd, modem) = start_ipmodemd(bins, dir, ours);
        let peers: String = ours
            .told_speak_v20
            .iter()
            .map(|station| format!("    \"{station}\" \"v20\"\n"))
            .collect();
        let station = Station::new(ours.call, &modem)
            .block(&format!("{}\npeers {{\n{peers}}}\n", ours.flexnet))
            .flexnet_node(HIGHEST_SSID);
        let station = match ours.neighbors {
            Neighbors::Found => station.port_with(PORT, PORT, "flexnet { find-neighbors #true; }"),
            Neighbors::Configured(neighbors) => {
                let mut station = station.port(PORT, PORT);
                for neighbor in neighbors {
                    station = station.flexnet_neighbor(neighbor);
                }
                station
            }
        };
        let packetd = Packetd::serving(bins, dir, &ours.call.to_lowercase(), &station);
        let client_socket = packetd.client.url();
        let monitor = runtime.block_on(watch(&client_socket));
        packetd.start_ports();
        Self { client_socket, monitor, seen: Vec::new(), _packetd: packetd, _ipmodemd: ipmodemd }
    }
}

struct Network {
    runtime: Runtime,
    fluxnet: Program,
    packetd_logs: Vec<PathBuf>,
    _dir: LogDir,
}

impl Network {
    fn start<const N: usize>(fluxnet_node: &str, ours: &[Ours; N]) -> (Self, [Node; N]) {
        let guest = Guest::reset();
        let dir = log_dir();
        let bins = bins();
        let runtime = Runtime::new().unwrap();
        let packetd_logs = ours.iter().map(|ours| dir.join(ours.log_name())).collect();
        let packetds = ours.each_ref().map(|ours| Node::start(&runtime, &bins, &dir, ours));
        let fluxnet = start_fluxnet(&guest, fluxnet_node, ours);
        (Self { runtime, fluxnet, packetd_logs, _dir: dir }, packetds)
    }

    fn finishes<T>(&self, future: impl Future<Output = T>) -> Option<T> {
        self.runtime.block_on(async { tokio::time::timeout(PATIENCE, future).await }).ok()
    }

    fn within<T>(&self, what: &str, future: impl Future<Output = T>) -> T {
        self.finishes(future)
            .unwrap_or_else(|| panic!("{what} did not finish within {PATIENCE:?}\n{}", self.log()))
    }

    #[track_caller]
    fn destinations_settle_at(&self, packetd: &Node, expected: &[Destination]) {
        let mut listed = Vec::new();
        self.finishes(async {
            let client = client_at(&packetd.client_socket).await;
            loop {
                listed = client.routes().await.unwrap().flexnet;
                if listed == expected {
                    break;
                }
                tokio::time::sleep(BETWEEN_LISTINGS).await;
            }
        });
        assert_eq!(listed, expected, "{}", self.log());
    }

    fn destinations_of<const N: usize>(&self, packetd: &Node) -> [Destination; N] {
        self.within("the learning of destinations", async {
            let client = client_at(&packetd.client_socket).await;
            flexnet_destinations(&client, PATIENCE).await
        })
    }

    fn frames_once(
        &self,
        packetd: &mut Node,
        awaited: &str,
        complete: impl Fn(&[Frame]) -> bool,
    ) -> Vec<Frame> {
        self.within(awaited, async {
            loop {
                let frames = ax25_frames(&packetd.seen);
                if complete(&frames) {
                    return frames;
                }
                let observed = packetd.monitor.recv().await.expect("packetd's monitor stays up");
                packetd.seen.push(observed);
            }
        })
    }

    #[track_caller]
    fn fluxnet_tells_a_user(&self, packetd: &Node, call: Call, expected: &str) {
        let mut told = String::new();
        self.finishes(async {
            let mut user = connected::<Ax25>(&packetd.client_socket, call).await;
            let banner = until_prompted(&mut user).await;
            loop {
                user.say("N").await;
                told = format!("{banner}{}", until_prompted(&mut user).await);
                if expected.starts_with(&told) {
                    break;
                }
                tokio::time::sleep(BETWEEN_LISTINGS).await;
            }
            user.say("B").await;
            told.push_str(&String::from_utf8(user.read_to_end().await).unwrap());
        });
        assert_eq!(told, expected, "{}", self.log());
    }

    fn log(&self) -> String {
        let packetds: String = self.packetd_logs.iter().map(|log| tail(log)).collect();
        format!("packetd:\n{packetds}\nFluxNet:\n{}", self.fluxnet.output())
    }
}

fn through(neighbor: &str, callsign: &str, highest: Ssid, cost: u32) -> Destination {
    Destination {
        addresses: Addresses {
            callsign: who(callsign),
            ssids: SsidRange::new(Ssid::S0, highest).unwrap(),
        },
        cost: NonZeroU32::new(cost).unwrap(),
        neighbor: id(neighbor),
        port: port_named(PORT),
        held_down: false,
    }
}

async fn until_prompted(user: &mut Taken<Ax25>) -> String {
    let mut said = Vec::new();
    while !said.ends_with(b"=>") {
        said.extend(user.hear().await.expect("FluxNet's node keeps the user's link up"));
    }
    String::from_utf8(said).unwrap()
}

fn first_text(frames: &[Frame], from: &str, to: &str) -> Option<String> {
    texts(&sent(frames, Sent { from, to })).into_iter().next()
}

fn hellos_of(network: &Network, packetd: &mut Node, ends: [&str; 2]) -> Vec<Frame> {
    let [a, b] = ends;
    network.frames_once(packetd, "the two hellos", |frames| {
        first_text(frames, a, b).is_some() && first_text(frames, b, a).is_some()
    })
}

#[test]
fn fluxnet_finds_packetd_by_its_announcement_and_places_the_link() {
    let to_fx1nod = &[Route { to: "FX1NOD", udp: AXUDP_GUEST }];
    let k1urf = Ours { told_speak_v20: &["FX1NOD"], routes: to_fx1nod, ..K1URF };
    let (network, [mut k1urf]) = Network::start("FX1NOD", &[k1urf]);
    network.destinations_settle_at(&k1urf, &[through("FX1NOD", "FX1NOD", Ssid::S3, 1)]);
    let frames = hellos_of(&network, &mut k1urf, ["K1URF", "FX1NOD"]);
    assert_eq!(
        unnumbered(&between(&frames, ["K1URF", "FX1NOD"])),
        ["FX1NOD>K1URF SABM p", "K1URF>FX1NOD UA f"],
        "{}",
        network.log()
    );
    assert_eq!(first_text(&frames, "K1URF", "FX1NOD").as_deref(), Some("05   \r"));
    assert_eq!(first_text(&frames, "FX1NOD", "K1URF").as_deref(), Some("03   \r"));
    network.fluxnet_tells_a_user(
        &k1urf,
        ax25_dial("FX1NOD", USER, PORT),
        "[FluxNet node FX1NOD]  type HELP\r=>Destinations:\r  FX1NOD via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r",
    );
}

#[test]
fn packetd_finds_fluxnet_by_its_announcement_and_places_the_link() {
    let (network, [mut k1urf]) = Network::start("N1FLX", &[K1URF]);
    network.destinations_settle_at(&k1urf, &[through("N1FLX", "N1FLX", Ssid::S3, 1)]);
    let frames = hellos_of(&network, &mut k1urf, ["K1URF", "N1FLX"]);
    assert_eq!(
        unnumbered(&between(&frames, ["K1URF", "N1FLX"])),
        ["K1URF>N1FLX SABM p", "N1FLX>K1URF UA f"],
        "{}",
        network.log()
    );
    assert_eq!(first_text(&frames, "K1URF", "N1FLX").as_deref(), Some("05   \r"));
    assert_eq!(first_text(&frames, "N1FLX", "K1URF").as_deref(), Some("03   \r"));
    network.fluxnet_tells_a_user(
        &k1urf,
        ax25_dial("N1FLX", USER, PORT),
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r",
    );
}

#[test]
fn packetd_told_that_flexnet_neighbors_speak_v20_joins_the_fluxnet_it_finds_with_one_sabm() {
    let flexnet = "flexnet { version \"v20\"; }";
    let k1urf = Ours { told_speak_v20: &[], flexnet, ..K1URF };
    let (network, [mut k1urf]) = Network::start("N1FLX", &[k1urf]);
    network.destinations_settle_at(&k1urf, &[through("N1FLX", "N1FLX", Ssid::S3, 1)]);
    let frames = hellos_of(&network, &mut k1urf, ["K1URF", "N1FLX"]);
    assert_eq!(
        unnumbered(&between(&frames, ["K1URF", "N1FLX"])),
        ["K1URF>N1FLX SABM p", "N1FLX>K1URF UA f"],
        "{}",
        network.log()
    );
}

#[test]
fn packetd_told_nothing_of_fluxnets_version_joins_once_its_xids_and_sabmes_go_unanswered() {
    let k1urf = Ours { told_speak_v20: &[], ..K1URF };
    let (network, [mut k1urf]) = Network::start("N1FLX", &[k1urf]);
    let [found] = network.destinations_of(&k1urf);
    assert_eq!(found.neighbor, id("N1FLX"), "{}", network.log());
    let frames = hellos_of(&network, &mut k1urf, ["K1URF", "N1FLX"]);
    let sabmes = ["K1URF>N1FLX SABME p"; 10];
    let opening =
        [&["K1URF>N1FLX XID p"; 2][..], &sabmes, &["K1URF>N1FLX SABM p", "N1FLX>K1URF UA f"]];
    assert_eq!(
        unnumbered(&between(&frames, ["K1URF", "N1FLX"])),
        opening.concat(),
        "{}",
        network.log()
    );
}

const W3URF: Ours = Ours { call: "W3URF", udp: 10295, ..K1URF };

struct Crossed {
    heard_by_the_caller: String,
    heard_by_the_answerer: String,
    at_the_callers_node: Vec<String>,
    at_the_answering_node: Vec<String>,
}

fn call_across_fluxnet(caller: &str) -> Crossed {
    let k1urf = Ours { told_speak_v20: &["N1FLX", "W3URF-2"], ..K1URF };
    let (network, [mut k1urf, mut w3urf]) = Network::start("N1FLX", &[k1urf, W3URF]);
    network.destinations_settle_at(
        &k1urf,
        &[through("N1FLX", "N1FLX", Ssid::S3, 1), through("N1FLX", "W3URF", Ssid::S5, 3)],
    );
    let (heard_by_the_caller, heard_by_the_answerer) =
        network.within("the call across FluxNet", async {
            let answering = listening(&w3urf.client_socket, ax25_listen("W3URF-2")).await;
            let answering = tokio::spawn(async move {
                let mut answerer = answering.accept().await;
                let heard = answerer.hear().await.expect("the caller's words");
                answerer.say("pong").await;
                answerer.hang_up().await;
                heard
            });
            let call = by_the_table(ax25_dial("W3URF-2", caller, PORT));
            let mut user = connected::<Ax25>(&k1urf.client_socket, call).await;
            user.say("ping").await;
            let heard = user.read_to_end().await;
            (heard, answering.await.unwrap())
        });
    let of_the_call =
        |frames: &[Frame]| unnumbered_with_paths(&between(frames, [caller, "W3URF-2"]));
    let all_six = |frames: &[Frame]| of_the_call(frames).len() == 6;
    let at_the_callers_node =
        network.frames_once(&mut k1urf, "the call's frames at the caller's node", all_six);
    let at_the_answering_node =
        network.frames_once(&mut w3urf, "the call's frames at the answering node", all_six);
    Crossed {
        heard_by_the_caller: String::from_utf8(heard_by_the_caller).unwrap(),
        heard_by_the_answerer: String::from_utf8(heard_by_the_answerer.to_vec()).unwrap(),
        at_the_callers_node: of_the_call(&at_the_callers_node),
        at_the_answering_node: of_the_call(&at_the_answering_node),
    }
}

#[test]
fn a_call_from_an_address_of_one_packetd_to_an_address_of_another_crosses_fluxnet() {
    let crossed = call_across_fluxnet("K1URF-1");
    assert_eq!(crossed.heard_by_the_caller, "pong\r");
    assert_eq!(crossed.heard_by_the_answerer, "ping\r");
    assert_eq!(
        crossed.at_the_callers_node,
        [
            "K1URF-1>W3URF-2 via N1FLX SABM p",
            "K1URF-1>W3URF-2 via N1FLX* SABM p",
            "W3URF-2>K1URF-1 via N1FLX* UA f",
            "K1URF-1>W3URF-2 via N1FLX* UA f",
            "W3URF-2>K1URF-1 via N1FLX* DISC p",
            "K1URF-1>W3URF-2 via N1FLX UA f",
        ]
    );
    assert_eq!(
        crossed.at_the_answering_node,
        [
            "K1URF-1>W3URF-2 via N1FLX* SABM p",
            "W3URF-2>K1URF-1 via N1FLX UA f",
            "W3URF-2>K1URF-1 via N1FLX* UA f",
            "W3URF-2>K1URF-1 via N1FLX DISC p",
            "K1URF-1>W3URF-2 via N1FLX* UA f",
            "W3URF-2>K1URF-1 via N1FLX* DISC p",
        ]
    );
}

#[test]
fn a_users_call_through_one_packetd_to_an_address_of_another_names_the_node_it_entered_at() {
    let crossed = call_across_fluxnet(USER);
    assert_eq!(crossed.heard_by_the_caller, "pong\r");
    assert_eq!(crossed.heard_by_the_answerer, "ping\r");
    assert_eq!(
        crossed.at_the_callers_node,
        [
            "K2USR>W3URF-2 via K1URF*,N1FLX SABM p",
            "K2USR>W3URF-2 via K1URF*,N1FLX* SABM p",
            "W3URF-2>K2USR via N1FLX*,K1URF UA f",
            "K2USR>W3URF-2 via K1URF*,N1FLX* UA f",
            "W3URF-2>K2USR via N1FLX*,K1URF DISC p",
            "K2USR>W3URF-2 via K1URF*,N1FLX UA f",
        ]
    );
    assert_eq!(
        crossed.at_the_answering_node,
        [
            "K2USR>W3URF-2 via K1URF*,N1FLX* SABM p",
            "W3URF-2>K2USR via N1FLX,K1URF UA f",
            "W3URF-2>K2USR via N1FLX*,K1URF UA f",
            "W3URF-2>K2USR via N1FLX,K1URF DISC p",
            "K2USR>W3URF-2 via K1URF*,N1FLX* UA f",
            "W3URF-2>K2USR via N1FLX*,K1URF DISC p",
        ]
    );
}

fn w3urf_behind_k1urf() -> (Network, [Node; 2]) {
    let k1urf = Ours { routes: &[TO_N1FLX, Route { to: "W3URF", udp: W3URF.udp }], ..K1URF };
    let w3urf = Ours { routes: &[Route { to: "K1URF", udp: K1URF.udp }], ..W3URF };
    Network::start("N1FLX", &[k1urf, w3urf])
}

#[test]
fn fluxnet_learns_of_a_packetd_beyond_another_and_takes_a_call_that_the_nearer_passes_on() {
    let (network, [mut k1urf, w3urf]) = w3urf_behind_k1urf();
    network.destinations_settle_at(
        &k1urf,
        &[through("N1FLX", "N1FLX", Ssid::S3, 1), through("W3URF", "W3URF", Ssid::S5, 1)],
    );
    network.destinations_settle_at(
        &w3urf,
        &[through("K1URF", "K1URF", Ssid::S5, 1), through("K1URF", "N1FLX", Ssid::S3, 3)],
    );
    let call = by_the_table(ax25_dial("N1FLX", "W3URF-1", PORT));
    network.fluxnet_tells_a_user(
        &w3urf,
        call,
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r  W3URF via K1URF (3)\r=>73!\r",
    );
    let of_the_call =
        |frames: &[Frame]| unnumbered_with_paths(&between(frames, ["W3URF-1", "N1FLX"]));
    let frames =
        network.frames_once(&mut k1urf, "the call's frames at the node between", |frames| {
            of_the_call(frames).len() == 8
        });
    assert_eq!(
        of_the_call(&frames),
        [
            "W3URF-1>N1FLX via K1URF SABM p",
            "W3URF-1>N1FLX via K1URF* SABM p",
            "N1FLX>W3URF-1 via K1URF UA f",
            "N1FLX>W3URF-1 via K1URF* UA f",
            "N1FLX>W3URF-1 via K1URF DISC p",
            "W3URF-1>N1FLX via K1URF* UA f",
            "N1FLX>W3URF-1 via K1URF* DISC p",
            "W3URF-1>N1FLX via K1URF UA f",
        ]
    );
}

#[test]
fn configured_as_neighbors_fluxnet_places_the_link_to_a_packetd_that_only_answers() {
    let fluxnet = &[r#"neighbor "N1FLX" port="axudp" passive=#true"#];
    let k1urf = Ours { neighbors: Neighbors::Configured(fluxnet), ..K1URF };
    let (network, [mut k1urf]) = Network::start("N1FLX", &[k1urf]);
    network.destinations_settle_at(&k1urf, &[through("N1FLX", "N1FLX", Ssid::S3, 1)]);
    let frames = hellos_of(&network, &mut k1urf, ["K1URF", "N1FLX"]);
    assert_eq!(
        unnumbered(&between(&frames, ["K1URF", "N1FLX"])),
        ["N1FLX>K1URF SABM p", "K1URF>N1FLX UA f"],
        "{}",
        network.log()
    );
    network.fluxnet_tells_a_user(
        &k1urf,
        ax25_dial("N1FLX", USER, PORT),
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r",
    );
}

#[test]
fn configured_as_neighbors_packetd_and_fluxnet_join_when_each_places_the_link() {
    let fluxnet = &[r#"neighbor "N1FLX" port="axudp""#];
    let k1urf = Ours { neighbors: Neighbors::Configured(fluxnet), ..K1URF };
    let (network, [k1urf]) = Network::start("N1FLX", &[k1urf]);
    let [found] = network.destinations_of(&k1urf);
    let ssids = SsidRange::new(Ssid::S0, Ssid::S3).unwrap();
    assert_eq!(found.addresses, Addresses { callsign: who("N1FLX"), ssids }, "{}", network.log());
    assert_eq!(found.neighbor, id("N1FLX"));
    assert_eq!(found.port, port_named(PORT));
}

#[test]
fn packetd_withdraws_a_packetd_beyond_it_that_is_gone_and_fluxnet_drops_the_route() {
    let (network, [k1urf, w3urf]) = w3urf_behind_k1urf();
    network.fluxnet_tells_a_user(
        &k1urf,
        ax25_dial("N1FLX", USER, PORT),
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r  W3URF via K1URF (3)\r=>73!\r",
    );
    drop(w3urf);
    network.destinations_settle_at(&k1urf, &[through("N1FLX", "N1FLX", Ssid::S3, 1)]);
    network.fluxnet_tells_a_user(
        &k1urf,
        ax25_dial("N1FLX", USER, PORT),
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r",
    );
}

#[test]
fn fluxnet_withdraws_a_packetd_beyond_it_that_is_gone_and_packetd_drops_the_route() {
    let (network, [k1urf, w3urf]) = Network::start("N1FLX", &[K1URF, W3URF]);
    network.destinations_settle_at(
        &k1urf,
        &[through("N1FLX", "N1FLX", Ssid::S3, 1), through("N1FLX", "W3URF", Ssid::S5, 3)],
    );
    drop(w3urf);
    network.destinations_settle_at(&k1urf, &[through("N1FLX", "N1FLX", Ssid::S3, 1)]);
    network.fluxnet_tells_a_user(
        &k1urf,
        ax25_dial("N1FLX", USER, PORT),
        "[FluxNet node N1FLX]  type HELP\r=>Destinations:\r  N1FLX via local (0)\r  \
         K1URF via K1URF (1)\r=>73!\r",
    );
}

const K4URF: Ours =
    Ours { call: "K4URF", udp: 10296, routes: &[Route { to: "K1URF", udp: K1URF.udp }], ..K1URF };

struct PassedOn {
    at_k1urf: Vec<String>,
    at_w3urf: Vec<String>,
    pid_at_w3urf: Option<Pid>,
    information_at_w3urf: Bytes,
}

fn ui_frame_through_k1urf_to_w3urf(source: &str) -> PassedOn {
    let k1urf = Ours { routes: &[TO_N1FLX, Route { to: "K4URF", udp: K4URF.udp }], ..K1URF };
    let (network, [k4urf, mut k1urf, mut w3urf]) = Network::start("N1FLX", &[K4URF, k1urf, W3URF]);
    network.destinations_settle_at(
        &k1urf,
        &[
            through("K4URF", "K4URF", Ssid::S5, 1),
            through("N1FLX", "N1FLX", Ssid::S3, 1),
            through("N1FLX", "W3URF", Ssid::S5, 3),
        ],
    );
    let through_k1urf = ax25::wire::Path::new(vec![station("K1URF")]).unwrap();
    let hello =
        ax25::wire::Send { via: through_k1urf, ..ax25_ui("W3URF-2", source, PORT, b"hello") };
    network.within("the sending of the UI frame", async {
        let client = client_at(&k4urf.client_socket).await;
        client.send(hello).await.expect("packetd sends the UI frame");
    });
    let of_the_frame = |frames: &[Frame]| sent(frames, Sent { from: source, to: "W3URF-2" });
    let at_k1urf = network
        .frames_once(&mut k1urf, "the UI frame at K1URF", |frames| of_the_frame(frames).len() == 3);
    let at_w3urf = network.frames_once(&mut w3urf, "the UI frame at W3URF", |frames| {
        !of_the_frame(frames).is_empty()
    });
    let at_w3urf = of_the_frame(&at_w3urf);
    PassedOn {
        at_k1urf: unnumbered_with_paths(&of_the_frame(&at_k1urf)),
        at_w3urf: unnumbered_with_paths(&at_w3urf),
        pid_at_w3urf: at_w3urf[0].pid,
        information_at_w3urf: at_w3urf[0].info.clone(),
    }
}

#[test]
fn a_ui_frame_through_packetd_and_then_fluxnet_reaches_the_packetd_beyond_them() {
    let passed_on = ui_frame_through_k1urf_to_w3urf("K4URF-1");
    assert_eq!(
        passed_on.at_k1urf,
        [
            "K4URF-1>W3URF-2 via K1URF UI",
            "K4URF-1>W3URF-2 via K1URF*,N1FLX UI",
            "K4URF-1>W3URF-2 via N1FLX* UI",
        ]
    );
    assert_eq!(passed_on.at_w3urf, ["K4URF-1>W3URF-2 via N1FLX* UI"]);
    assert_eq!(passed_on.pid_at_w3urf, Some(Pid::NoLayer3));
    assert_eq!(passed_on.information_at_w3urf, "hello");
}

#[test]
fn fluxnet_keeps_packetds_hop_in_the_path_of_a_ui_frame_from_a_source_it_has_no_route_to() {
    let passed_on = ui_frame_through_k1urf_to_w3urf(USER);
    assert_eq!(
        passed_on.at_k1urf,
        [
            "K2USR>W3URF-2 via K1URF UI",
            "K2USR>W3URF-2 via K1URF*,N1FLX UI",
            "K2USR>W3URF-2 via K1URF*,N1FLX* UI",
        ]
    );
    assert_eq!(passed_on.at_w3urf, ["K2USR>W3URF-2 via K1URF*,N1FLX* UI"]);
}
