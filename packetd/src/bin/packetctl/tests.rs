// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::num::{NonZeroU16, NonZeroU32};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use tokio::io::{AsyncBufReadExt, BufReader};
use urf::dial::SocketPath;
use urf::packet::Control;
use urf::packet::calls::{Ax25, Bind};
use urf::packet::double::{Double, Recorder, serve_at, serve_control};
use urf::packet::identity::File;

use clap::Parser;
use strum::IntoEnumIterator;
use urf::ax25::wire::Path;
use urf::monitor::wire::{
    Event, Frame as Monitored, Heard, How, Observed, Seen, Station, Watch, Watched,
};
use urf::monitor::{Frame, Hop};
use urf::netrom::Alias;
use urf::netrom::routing::{Destination, Obsolescence, Quality, Word};
use urf::netrom::wire::NeighborSettings;
use urf::packet::link::{Framing, Loss, Mode, Modulation, Occupancy, Offers, Port};
use urf::packet::wire::Bounded;
use urf::rose::MaxCalls;
use urf::station::testing::id;
use urf::station::wire::{
    Configuration, Identity, Loopback, Neighbor, NeighborOptions, NeighborRemove, NeighborStatus,
    PortIdentity, RouteAdd, RouteRemove, Routes, Step,
};
use urf::station::{Ssid, SsidRange};
use urf::{arngll, ax25, flexnet, netrom, port, rose};
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

use super::plan::Clients;
use super::{
    Args, Asked, Change, Command, control_socket, monitor, plan, query, recv, send, server_socket,
    test, up,
};

fn check(text: &str) -> String {
    plan::describe(&File::parse(text).unwrap().identity)
}

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn quality(n: u8) -> Quality {
    Quality::new(n).unwrap()
}

fn w2xyz() -> Neighbor {
    Neighbor {
        port: vhf(),
        address: id("W2XYZ"),
        via: Path::new(vec![id("RELAY"), id("WIDE1-1")]).unwrap(),
        mode: Some(Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2p }),
        netrom: Some(NeighborSettings {
            quality: Some(quality(192)),
            inp3: Some(Default::default()),
        }),
        max_calls: None,
        options: NeighborOptions::default(),
    }
}

fn to_31() -> rose::wire::Route {
    rose::wire::Route {
        prefix: "3100000000".parse::<urf::rose::Address>().unwrap(),
        digits: Bounded::new(4).unwrap(),
        neighbor: id("K2ABC-7"),
        port: vhf(),
    }
}

fn f6bvp_10() -> rose::wire::NamedNode {
    rose::wire::NamedNode {
        ax25: id("F6BVP-10"),
        address: "2080175526".parse::<urf::rose::Address>().unwrap(),
    }
}

fn changed(words: &str) -> Result<Change, String> {
    let words = ["packetctl"].into_iter().chain(words.split(' '));
    let args = Args::try_parse_from(words).map_err(|refused| refused.kind().to_string())?;
    let Some(Command::Control(command)) = args.command else {
        panic!("a command for the control socket");
    };
    match command.asked(std::path::Path::new("none")) {
        Ok(Asked::Change(change)) => Ok(change),
        Ok(asked) => panic!("a change, not {asked:?}"),
        Err(refused) => Err(refused.to_string()),
    }
}

#[test]
fn check_says_what_apply_sends() {
    assert_eq!(
        check(
            r#"
packetd { control unix "/run/packetd-control/control.sock" }
netrom {
    id "KZ2X-1"
    alias "KZ2X"
    route "W2XYZ" port="vhf" quality=192 inp3=#true
}
rose {
    ax25 "KZ2X-7"
    address "3100123456"
    address "3100123457"
    route "3100" mask=4 via="K2ABC-7" port="vhf"
    node "2080175526" "F6BVP-10"
}
reserve {
    address netrom "KZ2X-6"
    address netrom "KZ2X-5"
    address rose "3100123458"
}
arngll {
    address "KZ2X"
}
port "vhf" {
    address "KZ2X"
    digipeat "WIDE1-1" "RELAY"
}
"#
        ),
        "netrom node KZ2X-1 alias KZ2X addresses KZ2X-5 KZ2X-6\n\
         rose node KZ2X-7 at 3100-123456 3100-123457 3100-123458\n\
         arngll KZ2X\n\
         port vhf address KZ2X digipeat WIDE1-1 RELAY\n\
         neighbor W2XYZ port vhf netrom quality 192 inp3\n\
         neighbor K2ABC-7 port vhf\n\
         rose route 3100 mask 4 via K2ABC-7 port vhf\n\
         rose named node F6BVP-10 at 2080-175526\n"
    );
}

fn args(words: &[&str]) -> Args {
    Args::try_parse_from(["packetctl"].iter().chain(words)).unwrap()
}

#[test]
fn packetd_is_reached_at_the_control_socket_given_or_the_one_the_file_names() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("packetctl.kdl");
    std::fs::write(&file, "packetd { control unix \"/run/a/control.sock\"; }\n").unwrap();
    let file = file.to_str().unwrap();
    let named = control_socket(&args(&["--config", file, "up"])).unwrap();
    assert_eq!(named, "/run/a/control.sock".parse().unwrap());
    let given = args(&["--config", file, "--control", "/run/b/control.sock", "up"]);
    assert_eq!(control_socket(&given).unwrap(), "/run/b/control.sock".parse().unwrap());
}

#[test]
fn there_is_no_control_socket_unless_one_is_named() {
    let refused = control_socket(&args(&["--config", "none.kdl", "up"])).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "packetd's control socket is not known: give --control, or a packetd stanza in none.kdl"
    );
    let url = Args::try_parse_from(["packetctl", "--control", "http://127.0.0.1:50052", "up"]);
    assert_eq!(url.err().unwrap().kind(), clap::error::ErrorKind::ValueValidation);
}

#[tokio::test]
async fn up_serves_clients_and_then_starts_the_ports() {
    let dir = tempfile::tempdir().unwrap();
    let at = SocketPath::new(dir.path().join("control.sock")).unwrap();
    let (double, recorder) = Double::recording();
    serve_control(double, &at).await;
    let control = Control::over(urf::dial::dial(&at.into()).await.unwrap());
    assert_eq!(up(&control).await.unwrap(), "clients served\nports started\n");
    assert_eq!(recorder.steps(), ["serve_clients", "start_ports"]);
}

#[tokio::test]
async fn up_starts_the_ports_of_a_station_whose_packetd_serves_no_clients() {
    let dir = tempfile::tempdir().unwrap();
    let at = SocketPath::new(dir.path().join("control.sock")).unwrap();
    let (double, recorder) = Double::recording();
    recorder.serves_no_clients();
    serve_control(double, &at).await;
    let control = Control::over(urf::dial::dial(&at.into()).await.unwrap());
    assert_eq!(
        up(&control).await.unwrap(),
        "clients not served: packetd's configuration has no clients stanza\nports started\n"
    );
    assert_eq!(recorder.steps(), ["serve_clients", "start_ports"]);
}

#[test]
fn up_says_what_was_already_done() {
    assert_eq!(
        plan::brought_up(Clients::Served(Step::TakenBefore), Step::Taken),
        "clients already served\nports started\n"
    );
    assert_eq!(
        plan::brought_up(Clients::Served(Step::Taken), Step::TakenBefore),
        "clients served\nports already started\n"
    );
}

#[test]
fn the_digipeater_example_is_its_port() {
    assert_eq!(
        check(include_str!("../../../../docs/packetd/stations/n7lem-1/packetctl.kdl")),
        "port 2m address N7LEM-1 digipeat RELAY WIDE1-1\n"
    );
}

#[test]
fn a_station_with_netrom_and_rose_neighbors_is_its_node_and_routes() {
    assert_eq!(
        check(
            r#"
packetd {
    control unix "/run/packetd-control/control.sock"
}

netrom {
    id "KZ2X"
    alias "KZNODE"

    route "KA5D-7" port="udp0" quality=200 inp3=#true
    route "HB1BBS" port="udp0" quality=200
    route "KY2D" port="udp0" quality=200
    route "N3HYM" port="udp0" quality=200
    route "KW1U" port="kw1u" quality=200 inp3=#true
}

rose {
    ax25 "KZ2X"
    address "2403110100"
    route "2403110" via="KA5D-7" port="udp0"
}

arngll {
    address "KZ2X"
}
"#
        ),
        "netrom node KZ2X alias KZNODE\n\
         rose node KZ2X at 2403-110100\n\
         arngll KZ2X\n\
         neighbor KA5D-7 port udp0 netrom quality 200 inp3\n\
         neighbor HB1BBS port udp0 netrom quality 200\n\
         neighbor KY2D port udp0 netrom quality 200\n\
         neighbor N3HYM port udp0 netrom quality 200\n\
         neighbor KW1U port kw1u netrom quality 200 inp3\n\
         rose route 2403110 mask 7 via KA5D-7 port udp0\n"
    );
}

#[test]
fn the_identity_in_force_is_shown_with_its_generation() {
    let port = PortIdentity { port: vhf(), digipeat: vec![], address: Some(id("KZ2X")) };
    let identity = Identity { ports: vec![port], ..Identity::default() };
    assert_eq!(
        plan::configured(&Configuration { generation: 3, identity }),
        "generation 3\nport vhf address KZ2X\n"
    );
}

fn status(neighbor: Neighbor, configured: bool) -> NeighborStatus {
    NeighborStatus {
        neighbor,
        configured,
        heard_in: None,
        last_heard: None,
        frames_sent: 4,
        frames_received: 5,
        bytes_sent: 600,
        bytes_received: 700,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    }
}

#[test]
fn a_neighbor_is_shown_with_its_settings_and_what_was_observed_of_it() {
    let learned =
        Neighbor { via: Path::DIRECT, mode: None, netrom: None, address: id("N7LEM"), ..w2xyz() };
    let heard = NeighborStatus {
        heard_in: Some(Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc }),
        last_heard: Some("2026-12-16T12:00:00Z".parse().unwrap()),
        quality: Some(191),
        opening: Some(ax25::wire::Opening::V20Plus),
        ..status(learned, false)
    };
    assert_eq!(
        plan::neighbors(&[status(w2xyz(), true), heard]),
        "neighbor W2XYZ port vhf via RELAY WIDE1-1 mode G3RUH9600 IL2P netrom quality 192 inp3 \
         configured sent 4 received 5\n\
         neighbor N7LEM port vhf learned route quality 191 sent 4 received 5 \
         heard 2026-12-16T12:00:00Z in AFSK1200 HDLC opens v20+\n"
    );
}

#[test]
fn the_routes_are_the_nodes_and_routes_of_each_network_and_the_names_bound_here() {
    let node = Destination {
        station: id("KZ2X"),
        aliases: vec![Alias::new("KZNODE").unwrap(), Alias::new("KZBBS").unwrap()],
        neighbor: id("W2XYZ"),
        quality: quality(150),
        word: Word::Netrom { obsolescence: Obsolescence::count(6).unwrap() },
        port: vhf(),
    };
    let nameless = Destination { aliases: vec![], ..node.clone() };
    let bound = vec![
        Loopback::Ax25(ax25::wire::Name::new(id("KZ2X-7").into(), vec![vhf()])),
        Loopback::Netrom(netrom::wire::Name::Station { id: id("KZ2X"), advertise: vec![] }),
        Loopback::Rose(rose::wire::Name::new(rose::wire::Station {
            address: to_31().prefix,
            ax25: id("KZ2X"),
        })),
        Loopback::Rose(rose::wire::Name::Station {
            address: to_31().prefix,
            ax25: None,
            identifiers: None,
        }),
    ];
    let vk2dot = flexnet::wire::Destination {
        addresses: flexnet::Addresses {
            callsign: id("VK2DOT").callsign(),
            ssids: SsidRange::new(Ssid::S0, Ssid::S7).unwrap(),
        },
        cost: std::num::NonZeroU32::new(123).unwrap(),
        neighbor: id("DB0FHN"),
        port: vhf(),
        held_down: false,
    };
    let held_down = flexnet::wire::Destination { held_down: true, ..vk2dot.clone() };
    let routes = Routes {
        destinations: vec![node, nameless],
        rose: vec![to_31()],
        rose_nodes: vec![f6bvp_10()],
        flexnet: vec![vk2dot, held_down],
        loopback: bound,
    };
    assert_eq!(
        plan::routes(&routes),
        "netrom destination KZ2X KZNODE KZBBS via W2XYZ port vhf quality 150\n\
         netrom destination KZ2X via W2XYZ port vhf quality 150\n\
         rose route 3100 mask 4 via K2ABC-7 port vhf\n\
         rose named node F6BVP-10 at 2080-175526\n\
         flexnet destination VK2DOT 0-7 via DB0FHN port vhf cost 123\n\
         flexnet destination VK2DOT 0-7 via DB0FHN port vhf cost 123 held-down\n\
         loopback ax25 KZ2X-7 port vhf\n\
         loopback netrom KZ2X\n\
         loopback rose KZ2X at 3100-000000\n\
         loopback rose at 3100-000000\n"
    );
}

#[test]
fn a_neighbor_is_added_with_the_settings_given_and_removed_by_name() {
    assert_eq!(
        changed(
            "neighbor add W2XYZ vhf --via RELAY --via WIDE1-1 --mode G3RUH9600 IL2P \
             --netrom --quality 192 --inp3"
        ),
        Ok(Change::NeighborAdd(w2xyz()))
    );
    let plain = Neighbor { via: Path::DIRECT, mode: None, netrom: None, ..w2xyz() };
    assert_eq!(changed("neighbor add w2xyz vhf"), Ok(Change::NeighborAdd(plain)));
    assert_eq!(
        changed("neighbor remove W2XYZ vhf"),
        Ok(Change::NeighborRemove(NeighborRemove { port: vhf(), address: id("W2XYZ") }))
    );
}

#[test]
fn a_neighbor_is_added_with_its_options_and_shown_with_them() {
    let k2abc = Neighbor {
        address: id("K2ABC-7"),
        via: Path::DIRECT,
        mode: None,
        netrom: None,
        options: NeighborOptions {
            link: BTreeSet::from([ax25::wire::Workaround::LongInfoFields]),
            call: BTreeSet::from([rose::wire::Workaround::NoInterrupts]),
            no_diagnostics: false,
            dce_when_restarts_cross: true,
            calls_survive_link_reset: true,
        },
        ..w2xyz()
    };
    assert_eq!(
        changed(
            "neighbor add K2ABC-7 vhf --option calls_survive_link_reset \
             --option dce_when_restarts_cross --option nointerrupts --option long_info_fields"
        ),
        Ok(Change::NeighborAdd(k2abc.clone()))
    );
    let status = NeighborStatus {
        neighbor: k2abc,
        configured: true,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    };
    assert_eq!(
        plan::neighbors(&[status]),
        "neighbor K2ABC-7 port vhf options long_info_fields nointerrupts \
         dce_when_restarts_cross calls_survive_link_reset configured sent 0 received 0\n"
    );
    assert_eq!(
        check(
            "port \"vhf\" {\n    neighbor \"K2ABC-7\" {\n        options {\n            \
             calls_survive_link_reset\n            dce_when_restarts_cross\n            nointerrupts\n            \
             long_info_fields\n        }\n    }\n}\n"
        ),
        "port vhf\nneighbor K2ABC-7 port vhf options long_info_fields nointerrupts \
         dce_when_restarts_cross calls_survive_link_reset\n"
    );
}

#[test]
fn a_neighbor_is_added_with_its_channel_limit_and_shown_with_it() {
    let limited = Neighbor {
        via: Path::DIRECT,
        mode: None,
        netrom: None,
        max_calls: MaxCalls::try_from(254).ok(),
        ..w2xyz()
    };
    assert_eq!(changed("neighbor add W2XYZ vhf --max-calls 254"), Ok(Change::NeighborAdd(limited)));
    assert_eq!(
        check("port \"vhf\" {\n    neighbor \"W2XYZ\" max_calls=254\n}\n"),
        "port vhf\nneighbor W2XYZ port vhf max_calls 254\n"
    );
}

#[test]
fn a_channel_limit_out_of_range_is_refused() {
    assert_eq!(
        changed("neighbor add W2XYZ vhf --max-calls 4096"),
        Err("a channel limit is 1 to 4095, not 4096".into())
    );
}

#[test]
fn every_option_is_added_by_its_name() {
    let options = NeighborOptions {
        link: ax25::wire::Workaround::iter().collect(),
        call: rose::wire::Workaround::iter().collect(),
        no_diagnostics: true,
        dce_when_restarts_cross: true,
        calls_survive_link_reset: true,
    };
    let k2abc = Neighbor { via: Path::DIRECT, mode: None, netrom: None, options, ..w2xyz() };
    assert_eq!(
        changed(
            "neighbor add W2XYZ vhf --option long_info_fields --option segment_unnegotiated \
             --option long_data_packets --option message_per_packet --option nointerrupts \
             --option resend_after_reset --option confirms_collisions \
             --option nodiagnostics --option dce_when_restarts_cross \
             --option calls_survive_link_reset"
        ),
        Ok(Change::NeighborAdd(k2abc))
    );
}

#[test]
fn an_option_packetd_does_not_have_is_refused_naming_it() {
    assert_eq!(
        changed("neighbor add K2ABC-7 vhf --option keep_link_up"),
        Err("keep_link_up: no such option".into())
    );
    assert_eq!(
        changed("neighbor add K2ABC-7 vhf --linux-rose"),
        Err("unexpected argument found".into())
    );
}

#[test]
fn an_option_given_twice_is_refused_naming_it() {
    assert_eq!(
        changed("neighbor add W2XYZ vhf --option nointerrupts --option nointerrupts"),
        Err("nointerrupts: listed twice".into())
    );
}

#[test]
fn an_inp3_neighbor_is_added_with_a_limit_or_none_and_shown_with_it() {
    let add = "neighbor add W2XYZ vhf --netrom --inp3";
    for (given, shown) in [
        ("", ""),
        (" --negative-limit 10s", ""),
        (" --negative-limit 30s", " negative_limit 30s"),
        (" --negative-limit none", " negative_limit none"),
    ] {
        let Ok(Change::NeighborAdd(neighbor)) = changed(&format!("{add}{given}")) else {
            panic!("a neighbor is added with {given:?}");
        };
        let line =
            format!("neighbor W2XYZ port vhf netrom inp3{shown} configured sent 4 received 5\n");
        assert_eq!(plan::neighbors(&[status(neighbor, true)]), line);
    }
    let zero = "neighbor add W2XYZ vhf --netrom --inp3 --negative-limit 0s";
    assert_eq!(changed(zero), Err("invalid value for one of the arguments".into()));
}

#[test]
fn netrom_settings_need_netrom() {
    let missing = "one or more required arguments were not provided";
    assert_eq!(changed("neighbor add W2XYZ vhf --quality 192"), Err(missing.into()));
    assert_eq!(changed("neighbor add W2XYZ vhf --inp3"), Err(missing.into()));
    let limit = "neighbor add W2XYZ vhf --netrom --negative-limit 30s";
    assert_eq!(changed(limit), Err(missing.into()));
}

#[test]
fn a_rose_route_is_added_and_removed_and_a_node_forgotten() {
    assert_eq!(
        changed("route add 3100 4 K2ABC-7 vhf"),
        Ok(Change::RouteAdd(RouteAdd::Rose(to_31())))
    );
    assert_eq!(
        changed("route remove 3100 4 K2ABC-7 vhf"),
        Ok(Change::RouteRemove(RouteRemove::Rose(to_31())))
    );
    assert_eq!(
        changed("route forget KZ2X"),
        Ok(Change::RouteRemove(RouteRemove::Forget(id("KZ2X"))))
    );
    assert_eq!(
        changed("route add 31000000000 4 K2ABC-7 vhf"),
        Err("31000000000: a prefix is 1 to 10 digits".into())
    );
    assert_eq!(
        changed("route add 3100 11 K2ABC-7 vhf"),
        Err("11: a mask is 0 to 10 digits".into())
    );
}

#[test]
fn the_rose_nodes_far_ends_are_shown_one_to_a_line_as_the_file_gives_them() {
    let x121 = |digits: &str| digits.parse::<urf::rose::Address>().unwrap();
    let node = rose::wire::Node {
        ax25: id("KZ2X-7"),
        address: x121("3100123456"),
        coverage: vec![],
        far_ends: rose::wire::FarEnds::from([
            (
                x121("2080000000").prefix(4),
                BTreeSet::from([
                    rose::wire::Workaround::NoInterrupts,
                    rose::wire::Workaround::MessagePerPacket,
                ]),
            ),
            (
                x121("0000000000").prefix(0),
                BTreeSet::from([rose::wire::Workaround::ResendAfterReset]),
            ),
        ]),
    };
    let identity = Identity { rose: Some(node), ..Identity::default() };
    assert_eq!(
        plan::configured(&Configuration { identity: identity.clone(), generation: 7 }),
        "generation 7\n\
         rose node KZ2X-7 at 3100-123456\n\
         prefix \"0\" mask=0 { options { resend_after_reset } }\n\
         prefix \"2080\" { options { message_per_packet; nointerrupts } }\n"
    );
    assert_eq!(
        plan::describe(&urf::packet::identity::Identity {
            station: identity,
            neighbors: vec![],
            routes: vec![to_31()],
            rose_nodes: vec![],
        }),
        "rose node KZ2X-7 at 3100-123456\n\
         prefix \"0\" mask=0 { options { resend_after_reset } }\n\
         prefix \"2080\" { options { message_per_packet; nointerrupts } }\n\
         rose route 3100 mask 4 via K2ABC-7 port vhf\n"
    );
}

#[test]
fn a_rose_route_takes_no_option() {
    assert_eq!(
        changed("route add 3100 4 K2ABC-7 vhf --option nointerrupts"),
        Err("unexpected argument found".into())
    );
    assert_eq!(
        changed("route remove 3100 4 K2ABC-7 vhf --option nointerrupts"),
        Err("unexpected argument found".into())
    );
}

#[test]
fn a_prefix_block_is_shown_in_a_form_the_file_takes() {
    let shown = "prefix \"0\" mask=0 { options { resend_after_reset } }\n\
                 prefix \"2080\" { options { message_per_packet; nointerrupts } }\n";
    let file = format!("rose {{\nax25 \"KZ2X-7\"\naddress \"3100123456\"\n{shown}}}\n");
    assert_eq!(check(&file), format!("rose node KZ2X-7 at 3100-123456\n{shown}"));
}

#[test]
fn the_flexnet_node_is_shown_with_its_range_and_neighbors_and_each_neighbor_is_configured() {
    let file = r#"
flexnet {
    id "KZ2X-3"
    highest_ssid 9
    neighbor "N7LEM" port="vhf"
    neighbor "DB0FHN" port="udp0" passive=#true
}
"#;
    assert_eq!(
        check(file),
        "flexnet node KZ2X 3-9\n\
         flexnet neighbor DB0FHN port udp0 passive\n\
         flexnet neighbor N7LEM port vhf\n\
         neighbor DB0FHN port udp0\n\
         neighbor N7LEM port vhf\n"
    );
}

#[test]
fn a_flexnet_neighbor_that_is_relaxed_is_shown_as_one() {
    let file = r#"
flexnet {
    id "N7LEM-3"
    neighbor "VK2DOT" port="vhf" relaxed=#true
    neighbor "DB0FHN" port="udp0" passive=#true relaxed=#true
}
"#;
    assert_eq!(
        check(file),
        "flexnet node N7LEM 3-3\n\
         flexnet neighbor DB0FHN port udp0 passive relaxed\n\
         flexnet neighbor VK2DOT port vhf relaxed\n\
         neighbor DB0FHN port udp0\n\
         neighbor VK2DOT port vhf\n"
    );
}

fn monitoring(words: &[&str]) -> monitor::Command {
    let Some(Command::Monitor(command)) = args(words).command else {
        panic!("the monitor command");
    };
    command
}

fn hf() -> port::Name {
    "hf".parse().unwrap()
}

fn every_frame_on(ports: Vec<port::Name>) -> Watch {
    Watch { watched: Watched::Frames, ports, directions: vec![], ax25: None, arngll: None }
}

const HELLO: &[u8] = b"\xAE\x62\x82\xAE\x40\x40\xE0\x9C\x6E\x98\x8A\x9A\x40\x60\
    \xA4\x8A\x98\x82\xB2\x40\xE0\xAE\x92\x88\x8A\x64\x40\x65\x03\xF0Hello\rworld";

fn hello() -> Observed {
    let hop = |call, repeated| Hop { id: id(call), repeated };
    let frame = Frame {
        src: id("N7LEM"),
        dst: id("W1AW"),
        via: vec![hop("RELAY", true), hop("WIDE2-2", false)],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::from_static(b"Hello\rworld"),
    };
    Observed {
        port: vhf(),
        at: "2026-12-29T14:32:07Z".parse().unwrap(),
        how: How::Received(None),
        octets: Bytes::from_static(HELLO),
        frame: Monitored::Ax25(Seen { frame, modulus_known: true }),
    }
}

#[test]
fn monitor_takes_the_ports_to_watch() {
    assert!(monitoring(&["monitor"]).ports.is_empty());
    assert_eq!(monitoring(&["monitor", "vhf", "hf"]).ports, vec![vhf(), hf()]);
}

#[test]
fn monitor_takes_a_file_to_capture_to() {
    assert_eq!(monitoring(&["monitor", "vhf"]).capture, None);
    let capturing = monitoring(&["monitor", "vhf", "--capture", "vhf.pcapng"]);
    assert_eq!(capturing.ports, vec![vhf()]);
    assert_eq!(capturing.capture, Some("vhf.pcapng".into()));
}

#[test]
fn monitor_reaches_packetd_at_the_client_socket_given_or_the_one_the_file_names() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("packetctl.kdl");
    let packetd = r#"
packetd {
    control unix "/run/a/control.sock"
    server unix "/run/a/client.sock"
}
"#;
    std::fs::write(&file, packetd).unwrap();
    let file = file.to_str().unwrap();
    let named = server_socket(&args(&["--config", file, "monitor"])).unwrap();
    assert_eq!(named, "unix:/run/a/client.sock".parse().unwrap());
    let given = args(&["--config", file, "--server", "unix:/run/b/client.sock", "monitor"]);
    assert_eq!(server_socket(&given).unwrap(), "unix:/run/b/client.sock".parse().unwrap());
}

#[test]
fn there_is_no_client_socket_unless_one_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("packetctl.kdl");
    let unknown = |file: &std::path::Path| {
        format!(
            "packetd's client socket is not known: give --server, or a server line in the \
             packetd stanza in {}",
            file.display()
        )
    };
    let named = || server_socket(&args(&["--config", file.to_str().unwrap(), "monitor"]));
    assert_eq!(named().unwrap_err().to_string(), unknown(&file), "no file");
    std::fs::write(&file, "packetd { control unix \"/run/a/control.sock\"; }\n").unwrap();
    assert_eq!(named().unwrap_err().to_string(), unknown(&file), "a file without the line");
}

#[test]
fn monitor_watches_the_frames_of_the_ports_named_or_of_every_port() {
    let offered = [vhf(), hf()];
    assert_eq!(monitor::watch(vec![hf()], &offered).unwrap(), every_frame_on(vec![hf()]));
    assert_eq!(monitor::watch(vec![], &offered).unwrap(), every_frame_on(vec![]));
}

#[test]
fn monitor_refuses_a_port_packetd_does_not_have_and_lists_those_it_has() {
    let uhf = "uhf".parse::<port::Name>().unwrap();
    let refused = monitor::watch(vec![hf(), uhf], &[vhf(), hf()]).unwrap_err();
    assert_eq!(refused.to_string(), "packetd has no port uhf; its ports are vhf, hf");
}

#[test]
fn a_monitored_frame_is_shown_as_listen_shows_it() {
    assert_eq!(
        monitor::shown(&Event::Observed(Box::new(hello()))).as_deref(),
        Some(
            "14:32:07 rx vhf  N7LEM>W1AW via RELAY*,WIDE2-2  UI pid=F0 len=11\n    \
             Hello\n    world"
        )
    );
}

#[test]
fn monitor_says_how_many_frames_were_dropped() {
    assert_eq!(
        monitor::shown(&Event::Dropped(3)).as_deref(),
        Some("frames dropped because packetctl read too slowly: 3")
    );
}

#[test]
fn monitor_shows_the_octets_of_a_frame_that_cannot_be_decoded() {
    let undecodable =
        Observed { octets: Bytes::from_static(b"?!"), frame: Monitored::Undecodable, ..hello() };
    assert_eq!(
        monitor::shown(&Event::Observed(Box::new(undecodable))).as_deref(),
        Some("14:32:07 rx vhf  unreadable, 2 octets\n    3F 21")
    );
}

#[test]
fn monitor_shows_nothing_for_a_station_heard() {
    let station = Station::Ax25(id("N7LEM"));
    let heard = Heard { port: vhf(), at: hello().at, station, via: vec![] };
    assert_eq!(monitor::shown(&Event::Heard(heard)), None);
}

async fn prints_hello(capture: &[&str]) {
    let (double, recorder) = Double::recording();
    let server = serve_at(double).await.to_string();
    let words = [&["--server", &server, "monitor", "vhf"][..], capture].concat();
    let (command, server) = (monitoring(&words), server_socket(&args(&words)).unwrap());
    let (mut out, printed) = std::os::unix::net::UnixStream::pair().unwrap();
    printed.set_nonblocking(true).unwrap();
    let mut printed = BufReader::new(tokio::net::UnixStream::from_std(printed).unwrap()).lines();
    let running = tokio::spawn(async move { command.run(&server, &mut out).await });
    let followed = async {
        while recorder.watching() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        recorder.observes(Event::Observed(Box::new(hello())));
        let mut lines = Vec::new();
        for _ in 0..3 {
            lines.push(printed.next_line().await.unwrap().unwrap());
        }
        recorder.end_registration();
        (lines, running.await.unwrap().unwrap_err().to_string())
    };
    let (lines, ended) = tokio::time::timeout(Duration::from_secs(10), followed).await.unwrap();
    assert_eq!(
        lines,
        [
            "14:32:07 rx vhf  N7LEM>W1AW via RELAY*,WIDE2-2  UI pid=F0 len=11",
            "    Hello",
            "    world",
        ]
    );
    assert_eq!(ended, "packetd ended the stream of frames");
    assert_eq!(recorder.watches(), vec![v1::MonitorRequest::from(every_frame_on(vec![vhf()]))]);
}

#[tokio::test]
async fn monitor_prints_each_frame_until_packetd_ends_the_stream() {
    prints_hello(&[]).await;
}

#[tokio::test]
async fn monitor_saves_each_frame_it_prints_in_the_capture_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("vhf.pcapng");
    prints_hello(&["--capture", file.to_str().unwrap()]).await;
    let saved = std::fs::read(&file).unwrap();
    assert_eq!(saved.len(), 156);
    assert_eq!(&saved[96..137], HELLO);
}

fn testing(words: &[&str]) -> test::Command {
    let Some(Command::Test(command)) = args(words).command else {
        panic!("the test command");
    };
    command
}

#[test]
fn test_asks_the_station_three_times_with_64_octets_and_waits_10_seconds_for_each() {
    let command = testing(&["test", "n7lem", "vhf", "--from", "KZ2X-7"]);
    assert_eq!(command.remote.address, id("N7LEM"));
    assert_eq!(command.remote.port, vhf());
    assert_eq!(command.remote.from, id("KZ2X-7"));
    assert_eq!(command.remote.path().unwrap(), Path::DIRECT);
    assert_eq!(command.remote.timeout, Duration::from_secs(10));
    assert_eq!((command.count.get(), command.size), (3, 64));
}

#[test]
fn test_takes_a_path_a_count_a_size_and_a_time_to_wait() {
    let words = "test N7LEM vhf --from KZ2X-7 --via RELAY --via WIDE1-1 --count 5 --size 200 \
                 --timeout 1m";
    let command = testing(&words.split_whitespace().collect::<Vec<_>>());
    assert_eq!(
        command.remote.path().unwrap(),
        Path::new(vec![id("RELAY"), id("WIDE1-1")]).unwrap()
    );
    assert_eq!(command.remote.timeout, Duration::from_secs(60));
    assert_eq!((command.count.get(), command.size), (5, 200));
}

#[test]
fn test_refuses_a_count_of_none_a_time_that_is_none_and_an_address_that_is_none() {
    let refused = |words: &str| Args::try_parse_from(words.split_whitespace()).is_err();
    assert!(refused("packetctl test N7LEM vhf"), "no address to send from");
    assert!(refused("packetctl test N7LEM vhf --from KZ2X-7 --count 0"));
    assert!(refused("packetctl test N7LEM vhf --from KZ2X-7 --timeout soon"));
    assert!(refused("packetctl test N7LEM vhf --from KZ2X-77"));
}

#[test]
fn a_test_carries_its_number_and_then_printable_characters() {
    assert_eq!(test::pattern(1, 12), Bytes::from_static(b"1 !\"#$%&'()*"));
    assert_eq!(test::pattern(12, 5), Bytes::from_static(b"12 !\""));
    assert_eq!(test::pattern(12, 1), Bytes::from_static(b"1"));
    assert_eq!(test::pattern(1, 0), Bytes::new());
    let round = test::pattern(1, 98);
    assert_eq!(round[94..], *b"}~!\"");
}

fn tested(info: &'static [u8], ms: u64) -> ax25::wire::Tested {
    ax25::wire::Tested {
        info: Bytes::from_static(info),
        reception: None,
        elapsed: Duration::from_millis(ms),
    }
}

#[test]
fn a_test_says_what_came_back_and_when_and_whether_it_is_what_was_sent() {
    let sent = Bytes::from_static(b"1 !\"");
    let says = |answer: Option<ax25::wire::Tested>| {
        test::outcome(&sent, answer.as_ref(), Duration::from_secs(10))
    };
    assert_eq!(says(Some(tested(b"1 !\"", 1204))), "4 octets back in 1.204 s");
    assert_eq!(
        says(Some(tested(b"", 950))),
        "0 octets back in 0.950 s: the answer is empty, and 4 were sent"
    );
    assert_eq!(
        says(Some(tested(b"1 !", 950))),
        "3 octets back in 0.950 s: they differ from the 4 sent"
    );
    assert_eq!(says(None), "no answer within 10s");
    let nothing = test::outcome(&Bytes::new(), Some(&tested(b"", 950)), Duration::from_secs(10));
    assert_eq!(nothing, "0 octets back in 0.950 s");
}

#[test]
fn the_tests_end_with_how_many_were_answered_and_how_fast() {
    let sent = NonZeroU32::new(3).unwrap();
    let times = [1200, 1000, 1400].map(Duration::from_millis);
    assert_eq!(
        test::summary(sent, &times),
        "3 sent, 3 answered: least 1.000 s, mean 1.200 s, greatest 1.400 s"
    );
    assert_eq!(
        test::summary(sent, &times[..1]),
        "3 sent, 1 answered: least 1.200 s, mean 1.200 s, greatest 1.200 s"
    );
    assert_eq!(test::summary(sent, &[]), "3 sent, 0 answered");
}

async fn run_against(double: Double, words: &str) -> (anyhow::Result<()>, String) {
    let server = serve_at(double).await.to_string();
    let words: Vec<&str> = ["--server", &server].into_iter().chain(words.split(' ')).collect();
    let (command, server) = (testing(&words), server_socket(&args(&words)).unwrap());
    let mut out = Vec::new();
    let ended = command.run(&server, &mut out).await;
    (ended, String::from_utf8(out).unwrap())
}

#[tokio::test]
async fn test_binds_the_address_it_asks_from_and_prints_the_answer() {
    let (double, recorder) = Double::recording();
    recorder.answers_a_test_with(tested(b"1 !\"", 1204));
    let words = "test N7LEM vhf --from KZ2X-7 --count 1 --size 4";
    let (ended, printed) = run_against(double, words).await;
    ended.unwrap();
    assert_eq!(
        printed,
        "1: 4 octets back in 1.204 s\n\
         1 sent, 1 answered: least 1.204 s, mean 1.204 s, greatest 1.204 s\n"
    );
    let asked = ax25::wire::Test {
        port: vhf(),
        source: id("KZ2X-7"),
        destination: id("N7LEM"),
        via: Path::DIRECT,
        info: Bytes::from_static(b"1 !\""),
        mode: None,
    };
    assert_eq!(recorder.tests(), vec![v1::ax25::TestRequest::from(asked)]);
    let name = ax25::wire::Name::new(id("KZ2X-7").into(), vec![vhf()]);
    let bind = Bind::<Ax25> { name, backlog: None, answer_time: None };
    let bind = v1::bind_request::Protocol::Ax25(bind.into());
    assert_eq!(recorder.binds(), vec![v1::BindRequest { protocol: Some(bind) }]);
}

#[tokio::test]
async fn test_fails_when_the_station_answers_none() {
    let (double, _recorder) = Double::recording();
    let words = "test N7LEM vhf --from KZ2X-7 --count 1 --timeout 10ms";
    let (ended, printed) = run_against(double, words).await;
    assert_eq!(printed, "1: no answer within 10ms\n1 sent, 0 answered\n");
    assert_eq!(ended.unwrap_err().to_string(), "N7LEM did not answer on vhf");
}

fn querying(words: &[&str]) -> query::Command {
    let Some(Command::Query(command)) = args(words).command else {
        panic!("the query command");
    };
    command
}

fn queried(answer: ax25::wire::XidAnswer) -> ax25::wire::Queried {
    ax25::wire::Queried { answer, reception: None, elapsed: Duration::from_millis(1204) }
}

#[test]
fn query_says_each_thing_the_station_named() {
    use urf::ax25::codec::xid::HdlcOptions;
    let functions = HdlcOptions::SREJ | HdlcOptions::SREJ_MULTIFRAME | HdlcOptions::MOD128;
    let everything = ax25::wire::Parameters {
        functions: Some(ax25::wire::Functions::of(functions)),
        receive_info: Some(256),
        receive_window: Some(32),
        t1: Some(Duration::from_millis(4096)),
        n2: Some(10),
        compression: true,
    };
    let says = |named| query::answered(id("N7LEM"), &queried(ax25::wire::XidAnswer::Named(named)));
    assert_eq!(
        says(everything),
        [
            "N7LEM answered with an XID in 1.204 s",
            "modulo: 128",
            "reject: SREJ/multi-SREJ",
            "segmentation: no",
            "longest information field: 256 octets",
            "window: 32 frames",
            "acknowledgment timer T1: 4096 ms",
            "retries N2: 10",
            "compression: yes",
        ]
    );
    let functions = HdlcOptions::REJ | HdlcOptions::MOD8 | HdlcOptions::MOD128;
    let functions = functions | HdlcOptions::SEGMENTER;
    let few = ax25::wire::Parameters {
        functions: Some(ax25::wire::Functions::of(functions)),
        ..ax25::wire::Parameters::default()
    };
    assert_eq!(
        says(few),
        [
            "N7LEM answered with an XID in 1.204 s",
            "modulo: 8/128",
            "reject: REJ",
            "segmentation: yes",
        ]
    );
    assert_eq!(
        says(ax25::wire::Parameters::default()),
        ["N7LEM answered with an XID in 1.204 s", "it named no parameter"]
    );
}

#[test]
fn query_says_what_a_station_refused_with_or_sent_that_cannot_be_read() {
    use urf::ax25::wire::{Refusal, XidAnswer};
    let says = |answer| query::answered(id("N7LEM"), &queried(answer));
    assert_eq!(
        says(XidAnswer::Refused(Refusal::DisconnectedMode)),
        ["N7LEM refused the XID with DM in 1.204 s: as far as this shows, it speaks AX.25 2.0 \
          only"]
    );
    assert_eq!(
        says(XidAnswer::Refused(Refusal::FrameReject)),
        ["N7LEM refused the XID with FRMR in 1.204 s: as far as this shows, it speaks AX.25 2.0 \
          only"]
    );
    assert_eq!(
        says(XidAnswer::Unreadable(Bytes::from_static(b"?!"))),
        ["N7LEM answered in 1.204 s with an XID that cannot be read, 2 octets: 3F 21"]
    );
}

async fn query_against(double: Double, words: &str) -> (anyhow::Result<()>, String) {
    let server = serve_at(double).await.to_string();
    let words: Vec<&str> = ["--server", &server].into_iter().chain(words.split(' ')).collect();
    let (command, server) = (querying(&words), server_socket(&args(&words)).unwrap());
    let mut out = Vec::new();
    let ended = command.run(&server, &mut out).await;
    (ended, String::from_utf8(out).unwrap())
}

#[tokio::test]
async fn query_asks_from_the_address_given_along_the_path_given() {
    let (double, recorder) = Double::recording();
    let refused = ax25::wire::XidAnswer::Refused(ax25::wire::Refusal::DisconnectedMode);
    recorder.answers_a_query_with(queried(refused));
    let words = "query N7LEM vhf --from KZ2X-7 --via RELAY";
    let (ended, printed) = query_against(double, words).await;
    ended.unwrap();
    assert_eq!(
        printed,
        "N7LEM refused the XID with DM in 1.204 s: as far as this shows, it speaks AX.25 2.0 \
         only\n"
    );
    let asked = ax25::wire::Query {
        port: vhf(),
        source: id("KZ2X-7"),
        destination: id("N7LEM"),
        via: Path::new(vec![id("RELAY")]).unwrap(),
        mode: None,
    };
    assert_eq!(recorder.queries(), vec![v1::ax25::QueryRequest::from(asked)]);
}

#[tokio::test]
async fn query_fails_when_the_station_does_not_answer() {
    let (double, _recorder) = Double::recording();
    let words = "query N7LEM vhf --from KZ2X-7 --timeout 10ms";
    let (ended, printed) = query_against(double, words).await;
    assert_eq!(printed, "");
    assert_eq!(ended.unwrap_err().to_string(), "N7LEM did not answer on vhf within 10ms");
}

fn vhf0() -> Port {
    Port {
        name: "vhf0".parse::<port::Name>().unwrap(),
        offers: Offers::Radio { default: None, modes: vec![] },
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: NonZeroU16::new(256).unwrap(),
        paclen: NonZeroU16::new(236).unwrap(),
        arngll_protocol: None,
        loss: Some(Loss::new(0.00052).unwrap()),
        occupancy: Some(Occupancy::new(0.12).unwrap()),
        effective_packet_size: NonZeroU16::new(160),
    }
}

fn inet() -> Port {
    Port {
        name: "inet".parse::<port::Name>().unwrap(),
        paclen: NonZeroU16::new(256).unwrap(),
        loss: None,
        occupancy: None,
        effective_packet_size: NonZeroU16::new(256),
        ..vhf0()
    }
}

#[test]
fn a_port_is_a_line_with_its_paclen_its_effective_packet_size_its_loss_and_its_occupancy() {
    assert_eq!(
        plan::ports(&[vhf0()]),
        "vhf0: paclen 236, streams cut at 160, 0.52 frames lost per 1000 octets, \
         channel busy 12%\n"
    );
}

#[test]
fn a_port_with_no_loss_or_occupancy_is_a_line_without_them() {
    assert_eq!(plan::ports(&[inet()]), "inet: paclen 256, streams cut at 256\n");
}

#[test]
fn a_port_with_a_loss_and_no_occupancy_is_a_line_that_ends_with_the_loss() {
    assert_eq!(
        plan::ports(&[Port { occupancy: None, ..vhf0() }]),
        "vhf0: paclen 236, streams cut at 160, 0.52 frames lost per 1000 octets\n"
    );
}

#[test]
fn the_loopback_port_is_a_line_with_its_paclen_alone() {
    let loopback = Port {
        name: port::Name::local(),
        paclen: NonZeroU16::MAX,
        effective_packet_size: None,
        ..inet()
    };
    assert_eq!(plan::ports(&[loopback]), "LOCAL: paclen 65535\n");
}

#[tokio::test]
async fn ports_asks_the_control_socket_and_prints_a_line_for_each_port() {
    let dir = tempfile::tempdir().unwrap();
    let at = SocketPath::new(dir.path().join("control.sock")).unwrap();
    let (double, recorder) = Double::recording();
    recorder.ports_as(vec![vhf0(), inet()]);
    serve_control(double, &at).await;
    let control = Control::over(urf::dial::dial(&at.into()).await.unwrap());
    let Some(Command::Control(command)) = args(&["ports"]).command else {
        panic!("a command for the control socket");
    };
    let asked = command.asked(std::path::Path::new("none.kdl")).unwrap();
    assert_eq!(
        asked.of(&control).await.unwrap(),
        "vhf0: paclen 236, streams cut at 160, 0.52 frames lost per 1000 octets, \
         channel busy 12%\n\
         inet: paclen 256, streams cut at 256\n"
    );
}

fn sending(words: &[&str]) -> send::Command {
    let Some(Command::Send(command)) = args(words).command else {
        panic!("the send command");
    };
    command
}

fn receiving(words: &[&str]) -> recv::Command {
    let Some(Command::Recv(command)) = args(words).command else {
        panic!("the recv command");
    };
    command
}

fn ham(text: &str) -> arngll::Address {
    arngll::Address::parse(text).unwrap()
}

fn hi_by_ax25() -> ax25::wire::Send {
    ax25::wire::Send {
        port: vhf(),
        source: id("KZ2X"),
        destination: id("N7LEM"),
        via: Path::DIRECT,
        pid: ax25::wire::ClientPid::try_from(0xF0).unwrap(),
        info: Bytes::from_static(b"hi all"),
        mode: None,
    }
}

fn hi_by_arngll() -> arngll::wire::Send {
    arngll::wire::Send {
        port: vhf(),
        source: ham("KZ2X"),
        destination: arngll::wire::Destination::Station(ham("N7LEM/1")),
        relay: None,
        acknowledge: Some(true),
        payload: Bytes::from_static(b"hi all"),
        mode: None,
        protocol: None,
    }
}

#[test]
fn send_makes_a_ui_frame_with_the_path_and_the_pid_given() {
    let plain = sending(&["send", "N7LEM", "vhf", "hi all", "--from", "KZ2X"]);
    assert_eq!(plain.datagram().unwrap(), send::Datagram::Ui(hi_by_ax25()));

    let words = ["--from", "KZ2X", "--via", "RELAY", "--via", "WIDE1-1", "--pid", "204"];
    let routed = sending(&[&["send", "N7LEM", "vhf", "hi all"], &words[..]].concat());
    let expected = ax25::wire::Send {
        via: Path::new(vec![id("RELAY"), id("WIDE1-1")]).unwrap(),
        pid: ax25::wire::ClientPid::try_from(0xCC).unwrap(),
        ..hi_by_ax25()
    };
    assert_eq!(routed.datagram().unwrap(), send::Datagram::Ui(expected));
}

#[test]
fn send_makes_an_arngll_message_that_may_go_through_a_relay_and_need_no_answer() {
    let words = ["send", "N7LEM/1", "vhf", "hi all", "--from", "KZ2X", "--arngll"];
    let plain = sending(&words).datagram().unwrap();
    assert_eq!(plain, send::Datagram::Arngll(hi_by_arngll()));

    let relayed = sending(&[&words[..], &["--relay", "VK2DOT", "--no-ack"]].concat());
    let expected = arngll::wire::Send {
        relay: Some(ham("VK2DOT")),
        acknowledge: Some(false),
        ..hi_by_arngll()
    };
    assert_eq!(relayed.datagram().unwrap(), send::Datagram::Arngll(expected));
}

#[test]
fn send_refuses_an_option_of_the_other_protocol_and_too_many_digipeaters() {
    let kind = |words: &str| {
        let words = ["packetctl", "send", "N7LEM", "vhf", "hi", "--from", "KZ2X"]
            .into_iter()
            .chain(words.split(' '));
        Args::try_parse_from(words).map(|_| ()).unwrap_err().kind()
    };
    assert_eq!(kind("--relay VK2DOT"), clap::error::ErrorKind::MissingRequiredArgument);
    assert_eq!(kind("--no-ack"), clap::error::ErrorKind::MissingRequiredArgument);
    assert_eq!(kind("--arngll --via RELAY"), clap::error::ErrorKind::ArgumentConflict);
    assert_eq!(kind("--arngll --pid 204"), clap::error::ErrorKind::ArgumentConflict);

    let hops = ["--via", "RELAY"].repeat(9);
    let words = [&["send", "N7LEM", "vhf", "hi", "--from", "KZ2X"], &hops[..]].concat();
    let refused = sending(&words).datagram().unwrap_err();
    assert_eq!(refused.to_string(), "9 digipeaters: 8 is the most");
}

#[test]
fn what_came_of_an_arngll_message_is_said() {
    let words = ["send", "N7LEM", "vhf", "hi", "--from", "KZ2X", "--arngll"];
    let outcome = |command: send::Command, acknowledged, tries| {
        let sent = arngll::wire::Sent { acknowledged, tries };
        command.outcome(sent).map_err(|failed| failed.to_string())
    };
    let said = |text: &str| Ok(text.to_owned());
    let failed = |text: &str| Err(text.to_owned());
    assert_eq!(outcome(sending(&words), true, 2), said("acknowledged by N7LEM on port vhf, try 2"));
    assert_eq!(
        outcome(sending(&words), false, 3),
        failed("no acknowledgment from N7LEM after 3 tries")
    );
    assert_eq!(
        outcome(sending(&words), false, 1),
        failed("no acknowledgment from N7LEM after 1 try")
    );
    let unasked = sending(&[&words[..], &["--no-ack"]].concat());
    assert_eq!(outcome(unasked, false, 1), said("sent to N7LEM on port vhf"));
}

async fn send_against(double: Double, words: &[&str]) -> (anyhow::Result<()>, String) {
    let server = serve_at(double).await;
    let mut out = Vec::new();
    let ended = sending(words).run(&server, &mut out).await;
    (ended, String::from_utf8(out).unwrap())
}

#[tokio::test]
async fn send_hands_packetd_the_ui_frame_and_says_it_was_sent() {
    let (double, recorder) = Double::recording();
    let words = ["send", "N7LEM", "vhf", "hi all", "--from", "KZ2X"];
    let (ended, printed) = send_against(double, &words).await;
    ended.unwrap();
    assert_eq!(printed, "sent to N7LEM on port vhf\n");
    let packet = v1::send_pkt_request::Packet::Ax25(hi_by_ax25().into());
    assert_eq!(recorder.sent(), vec![v1::SendPktRequest { packet: Some(packet) }]);
}

#[tokio::test]
async fn send_fails_when_an_arngll_message_is_not_acknowledged() {
    let (double, recorder) = Double::recording();
    recorder.acknowledges(false);
    let words = ["send", "N7LEM/1", "vhf", "hi all", "--from", "KZ2X", "--arngll"];
    let (ended, printed) = send_against(double, &words).await;
    assert_eq!(printed, "");
    let failed = ended.unwrap_err().to_string();
    assert_eq!(failed, "no acknowledgment from N7LEM/1 after 3 tries");
    let packet = v1::send_pkt_request::Packet::Arngll(hi_by_arngll().into());
    assert_eq!(recorder.sent(), vec![v1::SendPktRequest { packet: Some(packet) }]);
}

fn noon() -> jiff::Timestamp {
    "2026-12-16T12:00:00Z".parse().unwrap()
}

fn ui_heard(via: &[&str], info: &'static [u8]) -> ax25::wire::Received {
    ax25::wire::Received {
        port: vhf(),
        at: noon(),
        source: id("KZ2X"),
        destination: id("W1AW-5"),
        via: via.iter().map(|call| Hop { id: id(call), repeated: true }).collect(),
        pid: 0xF0,
        command: true,
        poll: false,
        info: Bytes::from_static(info),
        reception: None,
    }
}

fn arngll_heard(relayed: Option<arngll::wire::Relayed>) -> arngll::wire::Received {
    arngll::wire::Received {
        port: vhf(),
        at: noon(),
        source: ham("W1AW"),
        destination: arngll::wire::Destination::Station(ham("N7LEM/1")),
        relayed,
        payload: Bytes::from_static(b"73"),
        reception: None,
        protocol: None,
    }
}

#[test]
fn a_ui_frame_is_shown_with_its_path_its_pid_and_its_text() {
    assert_eq!(
        recv::ui_shown(&ui_heard(&["N7LEM", "RELAY"], b"73")),
        "AX.25 KZ2X > W1AW-5 via N7LEM,RELAY pid 0xf0 on port vhf: 73"
    );
    assert_eq!(
        recv::ui_shown(&ui_heard(&[], b"73")),
        "AX.25 KZ2X > W1AW-5 pid 0xf0 on port vhf: 73"
    );
}

#[test]
fn a_control_character_in_a_datagram_does_not_reach_the_terminal() {
    assert_eq!(
        recv::ui_shown(&ui_heard(&[], b"\x1b[2Jgr\xc3\xbc\xc3\x9fe\r")),
        "AX.25 KZ2X > W1AW-5 pid 0xf0 on port vhf: .[2Jgr\u{fc}\u{df}e."
    );
}

#[test]
fn an_arngll_message_names_its_relay_and_which_way_it_was_going() {
    let through = |direction| {
        let relayed = arngll::wire::Relayed { relay: ham("VK2DOT"), direction };
        recv::arngll_shown(&arngll_heard(Some(relayed)))
    };
    assert_eq!(recv::arngll_shown(&arngll_heard(None)), "ARNGLL W1AW > N7LEM/1 on port vhf: 73");
    assert_eq!(
        through(Some(arngll::wire::Direction::TowardRelay)),
        "ARNGLL W1AW > N7LEM/1 via VK2DOT, toward relay on port vhf: 73"
    );
    assert_eq!(
        through(Some(arngll::wire::Direction::FromRelay)),
        "ARNGLL W1AW > N7LEM/1 via VK2DOT, from relay on port vhf: 73"
    );
    assert_eq!(through(None), "ARNGLL W1AW > N7LEM/1 via VK2DOT on port vhf: 73");
}

#[test]
fn an_arngll_message_for_everyone_or_for_a_group_says_so() {
    let to = |destination| {
        recv::arngll_shown(&arngll::wire::Received { destination, ..arngll_heard(None) })
    };
    assert_eq!(
        to(arngll::wire::Destination::AllStations),
        "ARNGLL W1AW > all stations on port vhf: 73"
    );
    let group = arngll::Group::Ipv6([0, 0, 0, 0, 0, 0, 1]);
    assert_eq!(
        to(arngll::wire::Destination::Group(group)),
        "ARNGLL W1AW > group FA01 on port vhf: 73"
    );
}

async fn recv_prints(hears: impl FnOnce(&Recorder), words: &[&str], expected: &str) {
    let (double, recorder) = Double::recording();
    let server = serve_at(double).await;
    let command = receiving(words);
    let (mut out, printed) = std::os::unix::net::UnixStream::pair().unwrap();
    printed.set_nonblocking(true).unwrap();
    let mut printed = BufReader::new(tokio::net::UnixStream::from_std(printed).unwrap()).lines();
    let running = tokio::spawn(async move { command.run(&server, &mut out).await });
    let followed = async {
        while recorder.binds().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        hears(&recorder);
        let line = printed.next_line().await.unwrap().unwrap();
        recorder.end_registration();
        (line, running.await.unwrap().unwrap_err().to_string())
    };
    let (line, ended) = tokio::time::timeout(Duration::from_secs(10), followed).await.unwrap();
    assert_eq!(line, expected);
    assert_eq!(ended, "packetd ended the endpoint");
}

#[tokio::test]
async fn recv_prints_each_ui_frame_until_packetd_ends_the_endpoint() {
    let hears = |recorder: &Recorder| recorder.hears(0, ui_heard(&[], b"73"));
    let expected = "AX.25 KZ2X > W1AW-5 pid 0xf0 on port vhf: 73";
    recv_prints(hears, &["recv", "vhf", "--from", "W1AW-5"], expected).await;
}

#[tokio::test]
async fn recv_prints_each_arngll_message_until_packetd_ends_the_endpoint() {
    let hears = |recorder: &Recorder| recorder.arngll_hears(0, arngll_heard(None));
    let expected = "ARNGLL W1AW > N7LEM/1 on port vhf: 73";
    recv_prints(hears, &["recv", "vhf", "--from", "N7LEM/1", "--arngll"], expected).await;
}

#[tokio::test]
async fn recv_stops_without_an_error_after_the_time_given() {
    let (double, recorder) = Double::recording();
    let server = serve_at(double).await;
    let words = ["recv", "vhf", "--from", "W1AW-5", "--timeout", "10ms"];
    let mut out = Vec::new();
    receiving(&words).run(&server, &mut out).await.unwrap();
    assert_eq!(out, b"");
    let name = ax25::wire::Name::new(id("W1AW-5").into(), vec![vhf()]);
    let bind = Bind::<Ax25> { name, backlog: None, answer_time: None };
    let bind = v1::bind_request::Protocol::Ax25(bind.into());
    assert_eq!(recorder.binds(), vec![v1::BindRequest { protocol: Some(bind) }]);
}
