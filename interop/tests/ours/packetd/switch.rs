// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use interop::packetd as support;
use support::{
    ChildGuard, LogDir, Packetd, Station, Taken, ax25_dial, ax25_listen, ax25_ui, bins, client_at,
    connected, free_ports, ipmodemd, listening, log_dir, port_named, soon, station, tail,
    until_async, watch,
};
use tokio::sync::mpsc::Receiver;
use urf::arngll::Address;
use urf::arngll::wire::{Arngll, Bind, Destination, ListenEvent, Name, Received, Send, Sent};
use urf::ax25;
use urf::ax25::wire::{Dial, Path};
use urf::monitor::wire::{Frame, How, Observed};
use urf::packet::calls::Ax25;
use urf::packet::{Arrival, Endpoint, Handle};

const SWITCHED: &str = "switch \"lan\"";
const SWITCHED_WITH_SHORT_FRAMES: &str = "switch \"lan\"\nmax_frame_size 100";

struct Three {
    _dir: LogDir,
    n7lem: Packetd,
    vk3xx: Packetd,
    vk2dot: Packetd,
    _ipmodemds: [ChildGuard; 3],
}

fn channel(name: &str, port: u16, stations: &[&str]) -> String {
    let routes: String = stations
        .iter()
        .map(|station| format!("    route \"{station}\" udp \"udp0\" \"127.0.0.1\" {port}\n"))
        .collect();
    format!("channel \"{name}\" {{\n    broadcast arngll=#true\n{routes}}}\n")
}

fn n7lem_and_vk2dot_on_two_ports_of_vk3xx(uhf: &str) -> Three {
    let dir = log_dir();
    let bins = bins();
    let [n7lem_udp, vk3xx_udp, vk2dot_udp] = free_ports::<3>();
    let ipmodemd = |name: &str, port: u16, channels: &str| {
        let file = format!("socket \"udp0\" bind udp \"127.0.0.1\" {port}\n{channels}");
        ipmodemd::Config::start_with_file(&bins, &dir.join(format!("ipmodemd-{name}.log")), &file)
    };
    let (n7lem_ipmodemd, n7lem_modem) =
        ipmodemd("n7lem", n7lem_udp, &channel("2m", vk3xx_udp, &["VK3XX", "VK2DOT"]));
    let both_channels =
        channel("2m", n7lem_udp, &["N7LEM"]) + &channel("70cm", vk2dot_udp, &["VK2DOT"]);
    let (vk3xx_ipmodemd, vk3xx_modem) = ipmodemd("vk3xx", vk3xx_udp, &both_channels);
    let (vk2dot_ipmodemd, vk2dot_modem) =
        ipmodemd("vk2dot", vk2dot_udp, &channel("70cm", vk3xx_udp, &["VK3XX", "N7LEM"]));

    let n7lem = Station::new("N7LEM", &n7lem_modem).port("vhf", "2m");
    let vk3xx = Station::new("VK3XX", &vk3xx_modem)
        .port_with("vhf", "2m", SWITCHED)
        .port_with("uhf", "70cm", uhf);
    let vk2dot = Station::new("VK2DOT", &vk2dot_modem).port("uhf", "70cm");
    Three {
        n7lem: Packetd::start(&bins, &dir, "n7lem", &n7lem),
        vk3xx: Packetd::start(&bins, &dir, "vk3xx", &vk3xx),
        vk2dot: Packetd::start(&bins, &dir, "vk2dot", &vk2dot),
        _dir: dir,
        _ipmodemds: [n7lem_ipmodemd, vk3xx_ipmodemd, vk2dot_ipmodemd],
    }
}

async fn n7lem_calls_vk2dot(three: &Three, via: &Path) -> (Taken<Ax25>, Taken<Ax25>) {
    let listener = listening(&three.vk2dot.client.url(), ax25_listen("VK2DOT")).await;
    let (from, dial) = ax25_dial("VK2DOT", "N7LEM", "vhf");
    let dial = Dial { via: via.clone(), ..dial };
    let client_socket = three.n7lem.client.url();
    let call = connected::<Ax25>(&client_socket, (from, dial));
    soon(async { tokio::join!(call, listener.accept()) }).await
}

fn a_call_along(via: &Path) {
    let three = n7lem_and_vk2dot_on_two_ports_of_vk3xx(SWITCHED);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let (mut caller, mut answered) = n7lem_calls_vk2dot(&three, via).await;
        assert_eq!(caller.remote(), station("VK2DOT"));
        assert_eq!(answered.remote(), station("N7LEM"));
        assert_eq!(caller.circuit.established().via, *via, "the path the caller is told");
        assert_eq!(answered.circuit.established().via, *via, "the path the called end is told");

        answered.say("hello from VK2DOT").await;
        assert_eq!(soon(caller.hear_line()).await, "hello from VK2DOT\r");
        caller.say("hello from N7LEM").await;
        assert_eq!(soon(answered.hear_line()).await, "hello from N7LEM\r");
        soon(caller.hang_up()).await;
        assert_eq!(soon(answered.hear()).await, None);
    });
}

#[test]
fn an_ax25_call_with_no_digipeater_crosses_the_switch_and_neither_end_is_told_of_one() {
    a_call_along(&Path::DIRECT);
}

#[test]
fn an_ax25_call_through_the_switching_station_as_a_digipeater_reaches_its_other_port() {
    a_call_along(&Path::new(vec![station("VK3XX")]).unwrap());
}

fn ham(address: &str) -> Address {
    Address::parse(address).unwrap()
}

async fn arngll_endpoint(client: &Handle, address: &str, port: &str) -> Endpoint<Arngll> {
    let name =
        Name { address: ham(address), port: port_named(port), groups: vec![], protocols: None };
    client.bind::<Arngll>(Bind { name }).await.unwrap()
}

fn packet(src: &str, port: &str, destination: Destination, payload: &'static [u8]) -> Send {
    Send {
        port: port_named(port),
        source: ham(src),
        destination,
        relay: None,
        acknowledge: None,
        payload: Bytes::from_static(payload),
        mode: None,
        protocol: None,
    }
}

async fn next_packet(endpoint: &mut Endpoint<Arngll>) -> Received {
    loop {
        let event = soon(endpoint.next()).await.expect("the endpoint stays open");
        if let ListenEvent::Received(packet) = event {
            return packet;
        }
    }
}

async fn hears_from_n7lem(
    endpoint: &mut Endpoint<Arngll>,
    destination: Destination,
    payload: &'static [u8],
) {
    let heard = next_packet(endpoint).await;
    assert_eq!(heard.source, ham("N7LEM"));
    assert_eq!(heard.destination, destination);
    assert_eq!(heard.relayed, None);
    assert_eq!(heard.payload, payload);
}

#[test]
fn an_arngll_packet_for_one_station_crosses_the_switch_and_its_acknowledgment_comes_back() {
    let three = n7lem_and_vk2dot_on_two_ports_of_vk3xx(SWITCHED);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let n7lem = client_at(&three.n7lem.client.url()).await;
        let vk2dot = client_at(&three.vk2dot.client.url()).await;
        let mut at_n7lem = arngll_endpoint(&n7lem, "N7LEM", "vhf").await;
        let mut at_vk2dot = arngll_endpoint(&vk2dot, "VK2DOT", "uhf").await;

        let here = packet("VK2DOT", "uhf", Destination::AllStations, b"VK2DOT is here");
        vk2dot.send_arngll(here).await.expect("a packet for all stations is sent");
        assert_eq!(next_packet(&mut at_n7lem).await.source, ham("VK2DOT"));

        let to_vk2dot = Destination::Station(ham("VK2DOT"));
        let hello = packet("N7LEM", "vhf", to_vk2dot, b"hello from N7LEM");
        let sent = soon(n7lem.send_arngll(Send { acknowledge: Some(true), ..hello })).await;
        assert_eq!(sent.expect("the packet is sent"), Sent { acknowledged: true, tries: 1 });
        hears_from_n7lem(&mut at_vk2dot, to_vk2dot, b"hello from N7LEM").await;
    });
}

#[test]
fn an_arngll_packet_for_all_stations_is_heard_once_at_the_switch_and_once_beyond_it() {
    let three = n7lem_and_vk2dot_on_two_ports_of_vk3xx(SWITCHED);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let n7lem = client_at(&three.n7lem.client.url()).await;
        let vk3xx = client_at(&three.vk3xx.client.url()).await;
        let vk2dot = client_at(&three.vk2dot.client.url()).await;
        let mut at_vk3xx = arngll_endpoint(&vk3xx, "VK3XX", "vhf").await;
        let mut at_vk2dot = arngll_endpoint(&vk2dot, "VK2DOT", "uhf").await;

        for payload in [&b"first"[..], b"second"] {
            let to_all = packet("N7LEM", "vhf", Destination::AllStations, payload);
            n7lem.send_arngll(to_all).await.expect("a packet for all stations is sent");
        }
        for endpoint in [&mut at_vk3xx, &mut at_vk2dot] {
            hears_from_n7lem(endpoint, Destination::AllStations, b"first").await;
            hears_from_n7lem(endpoint, Destination::AllStations, b"second").await;
        }
    });
}

async fn next_ui(endpoint: &mut Endpoint<Ax25>) -> ax25::wire::Received {
    loop {
        let arrival = soon(endpoint.next()).await.expect("the endpoint stays open");
        if let Arrival::Packet(packet) = arrival {
            return packet;
        }
    }
}

#[test]
fn a_ui_frame_longer_than_the_far_port_carries_is_dropped_and_the_next_one_crosses() {
    let three = n7lem_and_vk2dot_on_two_ports_of_vk3xx(SWITCHED_WITH_SHORT_FRAMES);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let n7lem = client_at(&three.n7lem.client.url()).await;
        let vk2dot = client_at(&three.vk2dot.client.url()).await;
        let mut at_vk2dot = vk2dot.bind::<Ax25>(ax25_listen("VK2DOT")).await.unwrap();
        let mut at_the_switch = watch(&three.vk3xx.client.url()).await;

        for info in [&[b'a'; 101][..], &[b'b'; 100]] {
            let ui = ax25_ui("VK2DOT", "N7LEM", "vhf", info);
            n7lem.send(ui).await.expect("a UI frame is sent");
        }
        let heard = next_ui(&mut at_vk2dot).await;
        assert_eq!(heard.source, station("N7LEM"));
        assert_eq!(heard.info, [b'b'; 100][..]);

        let mut seen = Vec::new();
        for _ in 0..3 {
            let observed = soon(at_the_switch.recv()).await.expect("the monitor stays open");
            let Frame::Ax25(frame) = observed.frame else { panic!("{observed:?}") };
            seen.push((observed.port, frame.frame.info.len()));
        }
        let (vhf, uhf) = (port_named("vhf"), port_named("uhf"));
        assert_eq!(seen, [(vhf.clone(), 101), (vhf, 100), (uhf, 100)]);
    });
}

const TREE_SETTLES: Duration = Duration::from_secs(8 * 60);

struct Peer {
    station: &'static str,
    udp: u16,
}

fn shared_channel(name: &str, peers: &[Peer]) -> String {
    let routes: String = peers
        .iter()
        .map(|Peer { station, udp }| {
            format!("    route \"{station}\" udp \"{name}\" \"127.0.0.1\" {udp}\n")
        })
        .collect();
    format!("channel \"{name}\" {{\n    broadcast arngll=#true\n{routes}}}\n")
}

struct TwoSwitches {
    dir: LogDir,
    n7lem: Packetd,
    vk3xx: Packetd,
    vk4yy: Packetd,
    vk2dot: Packetd,
    _ipmodemds: [ChildGuard; 4],
}

fn vk3xx_and_vk4yy_both_switch_between_n7lems_channel_and_vk2dots() -> TwoSwitches {
    let dir = log_dir();
    let bins = bins();
    let [n7lem_2m, vk3xx_2m, vk4yy_2m, vk3xx_70cm, vk4yy_70cm, vk2dot_70cm] = free_ports::<6>();
    let ipmodemd = |name: &str, file: &str| {
        ipmodemd::Config::start_with_file(&bins, &dir.join(format!("ipmodemd-{name}.log")), file)
    };
    let socket = |name: &str, udp: u16| format!("socket \"{name}\" bind udp \"127.0.0.1\" {udp}\n");
    let at = |station, udp| Peer { station, udp };
    let both_sockets = |on_2m, on_70cm| socket("2m", on_2m) + &socket("70cm", on_70cm);

    let others_on_2m = [at("VK3XX", vk3xx_2m), at("VK4YY", vk4yy_2m)];
    let (n7lem_ipmodemd, n7lem_modem) =
        ipmodemd("n7lem", &(socket("2m", n7lem_2m) + &shared_channel("2m", &others_on_2m)));
    let (vk3xx_ipmodemd, vk3xx_modem) = ipmodemd(
        "vk3xx",
        &(both_sockets(vk3xx_2m, vk3xx_70cm)
            + &shared_channel("2m", &[at("N7LEM", n7lem_2m), at("VK4YY", vk4yy_2m)])
            + &shared_channel("70cm", &[at("VK4YY", vk4yy_70cm), at("VK2DOT", vk2dot_70cm)])),
    );
    let (vk4yy_ipmodemd, vk4yy_modem) = ipmodemd(
        "vk4yy",
        &(both_sockets(vk4yy_2m, vk4yy_70cm)
            + &shared_channel("2m", &[at("N7LEM", n7lem_2m), at("VK3XX", vk3xx_2m)])
            + &shared_channel("70cm", &[at("VK3XX", vk3xx_70cm), at("VK2DOT", vk2dot_70cm)])),
    );
    let others_on_70cm = [at("VK3XX", vk3xx_70cm), at("VK4YY", vk4yy_70cm)];
    let (vk2dot_ipmodemd, vk2dot_modem) = ipmodemd(
        "vk2dot",
        &(socket("70cm", vk2dot_70cm) + &shared_channel("70cm", &others_on_70cm)),
    );

    let switching = |call: &str, modem: &support::Address, tree: &str| {
        Station::new(call, modem)
            .port_with("vhf", "2m", SWITCHED)
            .port_with("uhf", "70cm", SWITCHED)
            .block(&format!("switch \"lan\" {{\n{tree}}}\n"))
    };
    let n7lem = Station::new("N7LEM", &n7lem_modem).port("vhf", "2m");
    let vk3xx = switching("VK3XX", &vk3xx_modem, "    spanning_tree #true\n    priority 64\n");
    let vk4yy = switching("VK4YY", &vk4yy_modem, "    spanning_tree #true\n");
    let vk2dot = Station::new("VK2DOT", &vk2dot_modem).port("uhf", "70cm");
    TwoSwitches {
        n7lem: Packetd::start(&bins, &dir, "n7lem", &n7lem),
        vk3xx: Packetd::start(&bins, &dir, "vk3xx", &vk3xx),
        vk4yy: Packetd::start(&bins, &dir, "vk4yy", &vk4yy),
        vk2dot: Packetd::start(&bins, &dir, "vk2dot", &vk2dot),
        dir,
        _ipmodemds: [n7lem_ipmodemd, vk3xx_ipmodemd, vk4yy_ipmodemd, vk2dot_ipmodemd],
    }
}

struct Line {
    log: &'static str,
    says: &'static str,
}

async fn the_tree_has_settled(dir: &LogDir) {
    let awaited = [
        Line { log: "vk3xx.log", says: "port takes part switch=lan port=vhf" },
        Line { log: "vk3xx.log", says: "port takes part switch=lan port=uhf" },
        Line { log: "vk4yy.log", says: "port takes part switch=lan port=vhf" },
        Line { log: "vk4yy.log", says: "port is blocked switch=lan port=uhf" },
    ];
    let unsaid = async || {
        let unsaid: Vec<&str> = awaited
            .iter()
            .filter(|Line { log, says }| {
                !std::fs::read_to_string(dir.join(log)).unwrap_or_default().contains(says)
            })
            .map(|line| line.says)
            .collect();
        if unsaid.is_empty() { Ok(()) } else { Err(unsaid) }
    };
    let never = |unsaid: Vec<&str>| {
        let logs = tail(&dir.join("vk3xx.log")) + &tail(&dir.join("vk4yy.log"));
        format!("the switches' logs never said {unsaid:?}\n{logs}")
    };
    until_async(TREE_SETTLES, never, unsaid).await;
}

fn from_a_station(observed: &Observed) -> Option<String> {
    let Frame::Arngll(frame) = &observed.frame else { return None };
    if ![ham("N7LEM"), ham("VK2DOT")].contains(&frame.source) {
        return None;
    }
    let how = match observed.how {
        How::Received(_) => "heard",
        How::Transmitted(_) => "sent",
    };
    let payload = String::from_utf8_lossy(&frame.payload);
    Some(format!("{} {how} {}: {payload}", observed.port, frame.source))
}

async fn from_the_stations(monitor: &mut Receiver<Observed>, frames: usize) -> Vec<String> {
    let mut seen = Vec::new();
    while seen.len() < frames {
        let observed = soon(monitor.recv()).await.expect("the monitor stays open");
        seen.extend(from_a_station(&observed));
    }
    seen
}

#[test]
fn two_switches_in_a_loop_block_one_port_by_the_tree_and_send_a_packet_on_once() {
    let two = vk3xx_and_vk4yy_both_switch_between_n7lems_channel_and_vk2dots();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let n7lem = client_at(&two.n7lem.client.url()).await;
        let vk2dot = client_at(&two.vk2dot.client.url()).await;
        let mut at_n7lem = arngll_endpoint(&n7lem, "N7LEM", "vhf").await;
        let mut at_vk2dot = arngll_endpoint(&vk2dot, "VK2DOT", "uhf").await;
        let mut at_vk3xx = watch(&two.vk3xx.client.url()).await;
        let mut at_vk4yy = watch(&two.vk4yy.client.url()).await;
        let from_n7lem = |payload| packet("N7LEM", "vhf", Destination::AllStations, payload);

        n7lem.send_arngll(from_n7lem(b"before the wait")).await.expect("a packet is sent");
        the_tree_has_settled(&two.dir).await;
        for payload in [&b"after the wait"[..], b"once more"] {
            n7lem.send_arngll(from_n7lem(payload)).await.expect("a packet is sent");
            hears_from_n7lem(&mut at_vk2dot, Destination::AllStations, payload).await;
        }
        let here = packet("VK2DOT", "uhf", Destination::AllStations, b"VK2DOT is here");
        vk2dot.send_arngll(here).await.expect("a packet is sent");
        let heard = next_packet(&mut at_n7lem).await;
        assert_eq!(heard.source, ham("VK2DOT"));
        assert_eq!(heard.payload, b"VK2DOT is here"[..]);

        assert_eq!(
            from_the_stations(&mut at_vk3xx, 7).await,
            [
                "vhf heard N7LEM: before the wait",
                "vhf heard N7LEM: after the wait",
                "uhf sent N7LEM: after the wait",
                "vhf heard N7LEM: once more",
                "uhf sent N7LEM: once more",
                "uhf heard VK2DOT: VK2DOT is here",
                "vhf sent VK2DOT: VK2DOT is here",
            ]
        );
        assert_eq!(
            from_the_stations(&mut at_vk4yy, 7).await,
            [
                "vhf heard N7LEM: before the wait",
                "vhf heard N7LEM: after the wait",
                "uhf heard N7LEM: after the wait",
                "vhf heard N7LEM: once more",
                "uhf heard N7LEM: once more",
                "uhf heard VK2DOT: VK2DOT is here",
                "vhf heard VK2DOT: VK2DOT is here",
            ]
        );
    });
}
