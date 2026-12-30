// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use super::*;

const STATION: &str = r#"
listen unix "/run/urf/ipmodemd/ipmodemd.sock"

socket "udp0" bind udp "*" 10093
socket "udp1" bind udp "127.0.0.1" 10094
socket "tcp0" bind tcp "*" 10093

channel "inet" {
    broadcast "nodes" "QST-0"
    route "kz2x-12" udp "udp1" "localhost"          10095
    route "kw1u"    udp "udp0" "kw1u.net"           10093
    route "kw1u-0"  udp "udp0" "kw1u.net"           10093
    route "gb7xyz"  tcp connect "gb7xyz.example.net" 8093
    route "gb7zyx"  tcp listen "tcp0" "gb7zyx.ampr.org"
    route "n7lem"   kiss listen "tcp0" "192.0.2.9"
    route "g8pzt"   xaxtcp connect "g8pzt.ath.cx" 9393 alias="kidder" from="kz2x-10"
}

channel "f6bvp" {
    route "f6bvp" udp "udp0" "2001:db8::1" 10096
    route "*"     udp "udp0" "*"
}

channel "test" {
    broadcast "nodes" arngll=#true
    route "peer" udp "udp1" "127.0.0.1" 10096
}

channel "kiss" {
    route "*" kiss listen "tcp0" "*"
}
"#;

fn refusal(input: &str) -> String {
    Config::parse(input).unwrap_err().to_string()
}

fn with_routes(routes: &str) -> String {
    format!(
        "listen unix \"/run/ipmodemd.sock\"\n\
         socket \"udp0\" bind udp \"*\" 10093\n\
         channel \"a\" {{\n    route \"kw1u\" udp \"udp0\" \"kw1u.net\" 10093\n}}\n\
         channel \"b\" {{\n{routes}\n}}\n"
    )
}

fn refused_route(route: &str) -> String {
    refusal(&with_routes(route))
}

fn with_tcp(more: &str) -> String {
    format!(
        "listen unix \"/run/ipmodemd.sock\"\n\
         socket \"tcp0\" bind tcp \"*\" 10093\n\
         channel \"a\" {{\n    route \"kw1u\" tcp listen \"tcp0\" \"kw1u.net\"\n}}\n{more}\n"
    )
}

fn refused_socket(socket: &str) -> String {
    refusal(&with_tcp(socket))
}

#[test]
fn check_says_what_was_read() {
    assert_eq!(
        Config::parse(STATION).unwrap().summary().join("\n"),
        "listen: unix:/run/urf/ipmodemd/ipmodemd.sock\n\
         mtu: 500\n\
         socket udp0: udp *:10093\n\
         socket udp1: udp 127.0.0.1:10094\n\
         socket tcp0: tcp *:10093\n\
         channel inet broadcast: NODES QST-0\n\
         channel inet route KZ2X-12: udp to localhost:10095 from udp1\n\
         channel inet route KW1U: udp to kw1u.net:10093 from udp0\n\
         channel inet route KW1U-0: udp to kw1u.net:10093 from udp0\n\
         channel inet route GB7XYZ: tcp connect to gb7xyz.example.net:8093\n\
         channel inet route GB7ZYX: tcp listen on tcp0 for gb7zyx.ampr.org\n\
         channel inet route N7LEM: kiss listen on tcp0 for 192.0.2.9\n\
         channel inet route G8PZT: xaxtcp connect to KIDDER at g8pzt.ath.cx:9393 from KZ2X-10\n\
         channel f6bvp route F6BVP: udp to [2001:db8::1]:10096 from udp0\n\
         channel f6bvp route *: udp to and from anyone on udp0\n\
         channel test broadcast: NODES arngll=#true\n\
         channel test route PEER: udp to 127.0.0.1:10096 from udp1\n\
         channel kiss route *: kiss listen on tcp0 for anyone"
    );
}

#[test]
fn a_file_is_read_to_its_sockets_and_channels() {
    let config = Config::parse(
        "listen tcp \"127.0.0.1\" 50051\nmtu 330\n\
         socket \"udp0\" bind udp \"192.0.2.1\" 10093\n\
         channel \"inet\" { route \"*\" udp \"udp0\" \"KW1U.net\" 93; }",
    );
    let bind = Bind::One((Ipv4Addr::new(192, 0, 2, 1), 10093).into());
    let peer = Address::new("kw1u.net".parse().unwrap(), 93);
    let route =
        Route { station: Station::Any, reach: Reach::Peer(Remote::Udp { socket: 0, peer }) };
    assert_eq!(
        config,
        Ok(Config {
            listen: Listen::Tcp((Ipv4Addr::LOCALHOST, 50051).into()),
            mtu: 330,
            udp: vec![Socket { name: "udp0".into(), bind }],
            tcp: vec![],
            channels: vec![Channel {
                name: "inet".into(),
                broadcast: Broadcast::default(),
                routes: vec![route]
            }],
        })
    );
}

#[test]
fn a_file_without_listen_is_refused() {
    let input = with_tcp("").replace("listen unix \"/run/ipmodemd.sock\"\n", "");
    assert_eq!(refusal(&input), "missing listen");
}

#[test]
fn a_second_listen_is_refused() {
    assert_eq!(
        refused_socket("listen tcp \"127.0.0.1\" 50051"),
        "listen = \"tcp\": the modem interface is served in one place"
    );
}

#[test]
fn a_key_that_is_not_known_is_refused_with_its_line() {
    assert_eq!(
        refused_socket("mut 330"),
        "configuration does not match the schema:\n  \
         line 6: unknown key \"mut\" at the top level (did you mean \"mtu\"?)"
    );
    assert_eq!(
        refused_route("    rout \"kw1u\" udp \"udp0\" \"kw1u.net\" 93"),
        "configuration does not match the schema:\n  \
         line 7: unknown key \"rout\" in channel (did you mean \"route\"?)"
    );
}

#[test]
fn a_file_without_a_channel_is_refused() {
    assert_eq!(refusal("listen unix \"/run/ipmodemd.sock\""), "missing channel");
}

#[test]
fn a_channel_without_a_route_is_refused() {
    assert_eq!(refused_route(""), "missing channel \"b\" route");
    assert_eq!(refused_route("broadcast \"nodes\""), "missing channel \"b\" route");
}

#[test]
fn a_name_on_the_broadcast_line_that_is_no_station_is_refused() {
    let with_broadcast =
        |names: &str| refused_route(&format!("route \"*\" udp \"udp0\" \"*\"\nbroadcast {names}"));
    assert_eq!(
        with_broadcast("\"nodes\" \"qst-16\""),
        "channel \"b\" broadcast = \"qst-16\": SSID out of range (0-15): 16"
    );
    assert_eq!(
        with_broadcast("\"*\""),
        "channel \"b\" broadcast = \"*\": invalid character in callsign: *"
    );
}

#[test]
fn a_broadcast_line_allows_arnglls_groups_only_when_it_says_so() {
    let allows = |line: &str| {
        let route = "route \"*\" udp \"udp0\" \"*\"";
        let config = Config::parse(&with_routes(&format!("{route}\n{line}")));
        config.map(|config| config.channels[1].broadcast.arngll).map_err(|e| e.to_string())
    };
    assert_eq!(allows("broadcast \"NODES\" arngll=#true"), Ok(true));
    assert_eq!(allows("broadcast \"NODES\" arngll=#false"), Ok(false));
    assert_eq!(allows("broadcast \"NODES\""), Ok(false));
    assert_eq!(allows(""), Ok(false));
    assert_eq!(
        allows("broadcast \"NODES\" arngll=\"yes\""),
        Err("channel \"b\" broadcast arngll = \"yes\": expected #true or #false".to_owned())
    );
}

#[test]
fn a_broadcast_line_may_allow_arnglls_groups_and_name_no_ax25_destination() {
    let route = "route \"*\" udp \"udp0\" \"*\"";
    let config = Config::parse(&with_routes(&format!("{route}\nbroadcast arngll=#true"))).unwrap();
    assert_eq!(config.channels[1].broadcast, Broadcast { names: vec![], arngll: true });
    assert_eq!(
        config.summary()[4..],
        ["channel b broadcast: arngll=#true", "channel b route *: udp to and from anyone on udp0"]
    );
}

#[test]
fn a_broadcast_line_that_allows_nothing_is_refused_with_what_it_needs() {
    let route = "route \"*\" udp \"udp0\" \"*\"";
    let refused = |line: &str| refused_route(&format!("{route}\n{line}"));
    let why = "channel \"b\" broadcast = \"\": expected a destination or arngll=#true";
    assert_eq!(refused("broadcast"), why);
    assert_eq!(refused("broadcast arngll=#false"), why);
}

#[test]
fn two_channels_with_one_name_are_refused() {
    let route = "route \"n7lem\" tcp listen \"tcp0\" \"n7lem.net\"";
    assert_eq!(
        refused_socket(&format!("channel \"a\" {{ {route}; }}")),
        "channel = \"a\": duplicate channel name"
    );
}

#[test]
fn two_routes_of_a_channel_with_one_name_are_refused_whatever_their_case() {
    assert_eq!(
        refused_route(
            "route \"n7lem\" udp \"udp0\" \"n7lem.net\" 93\n\
             route \"N7LEM\" udp \"udp0\" \"n7lem.net\" 94"
        ),
        "channel \"b\" route = \"N7LEM\": duplicate route name"
    );
}

#[test]
fn a_second_route_of_a_channel_that_names_no_station_is_refused() {
    assert_eq!(
        refused_route(
            "route \"*\" udp \"udp0\" \"n7lem.net\" 93\n\
             route \"*\" udp \"udp0\" \"vk2dot.net\" 93"
        ),
        "channel \"b\" route = \"*\": duplicate route name"
    );
    assert_eq!(
        refused_route(
            "route \"*\" udp \"udp0\" \"n7lem.net\" 93\n\
             route \"*\" udp \"udp0\" \"*\""
        ),
        "channel \"b\" route = \"*\": duplicate route name"
    );
}

#[test]
fn a_route_whose_name_is_no_station_is_refused() {
    assert_eq!(
        refused_route("route \"n7lem-16\" udp \"udp0\" \"n7lem.net\" 93"),
        "channel \"b\" route = \"n7lem-16\": SSID out of range (0-15): 16"
    );
}

#[test]
fn a_route_of_another_kind_is_refused() {
    let reason = "expected udp, tcp connect, tcp listen, kiss listen or xaxtcp connect";
    assert_eq!(
        refused_route("route \"n7lem\" sctp \"udp0\" \"n7lem.net\" 93"),
        format!("channel \"b\" route \"n7lem\" = \"sctp\": {reason}")
    );
    assert_eq!(
        refused_route("route \"n7lem\" kiss connect \"n7lem.net\" 93"),
        format!("channel \"b\" route \"n7lem\" = \"kiss\": {reason}")
    );
}

#[test]
fn a_route_with_too_much_or_too_little_is_refused() {
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp0\" \"n7lem.net\""),
        "channel \"b\" route \"n7lem\" udp = \"\": expected a socket, a host and a port number"
    );
    assert_eq!(
        refused_route("route \"n7lem\" tcp connect \"n7lem.net\""),
        "channel \"b\" route \"n7lem\" tcp connect = \"\": expected a host and a port number"
    );
    assert_eq!(
        refused_route("route \"n7lem\" kiss listen \"tcp0\" \"n7lem.net\" 93"),
        "channel \"b\" route \"n7lem\" kiss listen = \"\": expected a socket and a host"
    );
}

#[test]
fn an_xaxtcp_route_has_the_servers_host_port_number_and_alias_and_this_stations_address() {
    let input = with_routes(
        "route \"g8pzt\" xaxtcp connect \"g8pzt.ath.cx\" 9393 alias=\"KIDDER\" from=\"KZ2X-10\"",
    );
    let config = Config::parse(&input).unwrap();
    let remote = Remote::XaxtcpConnect {
        peer: Address::new("g8pzt.ath.cx".parse().unwrap(), 9393),
        alias: "KIDDER".parse().unwrap(),
        from: "KZ2X-10".parse().unwrap(),
    };
    assert_eq!(
        config.channels[1].routes,
        [Route { station: "G8PZT".parse().unwrap(), reach: Reach::Peer(remote) }]
    );
}

fn refused_xaxtcp(rest: &str) -> String {
    refused_route(&format!("route \"g8pzt\" xaxtcp connect {rest}"))
}

#[test]
fn an_xaxtcp_route_without_a_host_and_a_port_number_is_refused() {
    assert_eq!(
        refused_xaxtcp("\"g8pzt.ath.cx\" alias=\"KIDDER\" from=\"KZ2X-10\""),
        "channel \"b\" route \"g8pzt\" xaxtcp connect = \"\": expected a host and a port number"
    );
}

#[test]
fn an_xaxtcp_route_without_an_alias_or_with_one_no_address_field_holds_is_refused() {
    let reason = "expected the server's alias, one to six letters and digits";
    assert_eq!(
        refused_xaxtcp("\"g8pzt.ath.cx\" 9393 from=\"KZ2X-10\""),
        format!("channel \"b\" route \"g8pzt\" xaxtcp connect alias = \"\": {reason}")
    );
    assert_eq!(
        refused_xaxtcp("\"g8pzt.ath.cx\" 9393 alias=\"KIDDER-1\" from=\"KZ2X-10\""),
        format!("channel \"b\" route \"g8pzt\" xaxtcp connect alias = \"KIDDER-1\": {reason}")
    );
}

#[test]
fn an_xaxtcp_route_without_this_stations_address_or_with_what_is_none_is_refused() {
    let reason = "expected this station's address, such as KZ2X-10";
    assert_eq!(
        refused_xaxtcp("\"g8pzt.ath.cx\" 9393 alias=\"KIDDER\""),
        format!("channel \"b\" route \"g8pzt\" xaxtcp connect from = \"\": {reason}")
    );
    assert_eq!(
        refused_xaxtcp("\"g8pzt.ath.cx\" 9393 alias=\"KIDDER\" from=\"KZ2X-16\""),
        format!("channel \"b\" route \"g8pzt\" xaxtcp connect from = \"KZ2X-16\": {reason}")
    );
}

#[test]
fn an_alias_or_an_address_on_a_route_that_is_not_xaxtcp_is_refused() {
    let reason = "only an xaxtcp route takes it";
    assert_eq!(
        refused_route("route \"n7lem\" tcp connect \"n7lem.net\" 93 alias=\"KIDDER\""),
        format!("channel \"b\" route \"n7lem\" alias = \"KIDDER\": {reason}")
    );
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp0\" \"n7lem.net\" 93 from=\"KZ2X-10\""),
        format!("channel \"b\" route \"n7lem\" from = \"KZ2X-10\": {reason}")
    );
}

#[test]
fn a_route_on_a_socket_that_is_not_there_is_refused() {
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp9\" \"n7lem.net\" 93"),
        "channel \"b\" route \"n7lem\" udp = \"udp9\": no UDP socket has this name"
    );
    assert_eq!(
        refused_route("route \"n7lem\" tcp listen \"udp0\" \"n7lem.net\""),
        "channel \"b\" route \"n7lem\" tcp listen = \"udp0\": no TCP socket has this name"
    );
}

#[test]
fn a_route_whose_host_is_neither_an_address_nor_a_name_is_refused() {
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp0\" \"two words\" 93"),
        "channel \"b\" route \"n7lem\" udp = \"two words\": \
         the host is not an IP address or a DNS name"
    );
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp0\" \"\" 93"),
        "channel \"b\" route \"n7lem\" udp = \"\": it has no host"
    );
}

#[test]
fn a_route_whose_port_number_is_out_of_range_is_refused() {
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp0\" \"n7lem.net\" 0"),
        "channel \"b\" route \"n7lem\" udp = \"0\": expected an integer from 1 to 65535"
    );
}

#[test]
fn a_route_to_an_address_of_a_family_its_socket_does_not_have_is_refused() {
    let channel = "channel \"b\" { route \"n7lem\" udp \"udp1\" \"2001:db8::1\" 93; }";
    assert_eq!(
        refused_socket(&format!("socket \"udp1\" bind udp \"127.0.0.1\" 10094\n{channel}")),
        "channel \"b\" route \"n7lem\" udp = \"2001:db8::1\": \
         socket \"udp1\" has no IPv6 address"
    );
}

#[test]
fn routes_of_two_channels_with_one_name_socket_host_and_port_are_refused() {
    let refused = |known: &str, name: &str| {
        let route = format!("route \"{name}\" udp \"udp0\" \"KW1U.net\" 10093");
        let input = with_routes(&route);
        refusal(&input.replace("route \"kw1u\"", &format!("route \"{known}\"")))
    };
    assert_eq!(
        refused("f6bvp-5", "F6BVP-5"),
        "channel \"b\" route \"F6BVP-5\" socket \"udp0\" = \"kw1u.net:10093\": \
         already on channel \"a\" from this socket under the same name"
    );
    assert_eq!(
        refused("f6bvp", "F6BVP"),
        "channel \"b\" route \"F6BVP\" socket \"udp0\" = \"kw1u.net:10093\": \
         already on channel \"a\" from this socket under the same name"
    );
    assert_eq!(
        refused("*", "*"),
        "channel \"b\" route \"*\" socket \"udp0\" = \"kw1u.net:10093\": \
         already on channel \"a\" from this socket under the same name"
    );
}

#[test]
fn routes_of_two_channels_with_other_names_may_have_one_socket_host_and_port() {
    let config = Config::parse(
        r#"
listen unix "/run/ipmodemd.sock"
socket "udp0" bind udp "*" 10093
channel "inet" {
    broadcast "NODES" "QST"
    route "KW1U" udp "udp0" "kw1u.net" 10093
    route "F6BVP-5" udp "udp0" "f6bvp.example.net" 10096
}
channel "f6bvp" {
    broadcast "NODES"
    route "F6BVP" udp "udp0" "f6bvp.example.net" 10096
}
channel "others" {
    route "*" udp "udp0" "f6bvp.example.net" 10096
}
"#,
    );
    assert_eq!(
        config.unwrap().summary()[3..],
        [
            "channel inet broadcast: NODES QST",
            "channel inet route KW1U: udp to kw1u.net:10093 from udp0",
            "channel inet route F6BVP-5: udp to f6bvp.example.net:10096 from udp0",
            "channel f6bvp broadcast: NODES",
            "channel f6bvp route F6BVP: udp to f6bvp.example.net:10096 from udp0",
            "channel others route *: udp to f6bvp.example.net:10096 from udp0",
        ]
    );
}

#[test]
fn routes_of_two_channels_with_one_socket_and_caller_are_refused() {
    assert_eq!(
        refused_socket("channel \"b\" { route \"n7lem\" kiss listen \"tcp0\" \"kw1u.net\"; }"),
        "channel \"b\" route \"n7lem\" socket \"tcp0\" = \"kw1u.net\": \
         already on channel \"a\" from this socket"
    );
}

#[test]
fn routes_of_two_channels_to_two_ports_of_one_host_are_accepted() {
    let input = with_routes("route \"n7lem\" udp \"udp0\" \"kw1u.net\" 10094");
    assert_eq!(Config::parse(&input).map(|config| config.channels.len()), Ok(2));
}

#[test]
fn a_caller_that_is_both_a_tcp_peer_and_a_kiss_host_is_refused() {
    assert_eq!(
        refusal(&with_tcp("").replace(
            "\"kw1u.net\"\n",
            "\"kw1u.net\"\n    route \"n7lem\" kiss listen \"tcp0\" \"kw1u.net\"\n"
        )),
        "channel \"a\" route \"n7lem\" socket \"tcp0\" = \"kw1u.net\": \
         another route of the channel has it with the other of tcp and kiss"
    );
}

#[test]
fn a_socket_that_no_route_uses_is_refused() {
    assert_eq!(
        refused_socket("socket \"udp0\" bind udp \"*\" 10093"),
        "socket = \"udp0\": no route uses it"
    );
    assert_eq!(
        refused_socket("socket \"tcp1\" bind tcp \"*\" 10094"),
        "socket = \"tcp1\": no route uses it"
    );
}

#[test]
fn two_sockets_with_one_name_are_refused() {
    assert_eq!(
        refused_socket("socket \"tcp0\" bind udp \"*\" 10094"),
        "socket = \"tcp0\": duplicate socket name"
    );
}

#[test]
fn two_sockets_with_one_address_are_refused() {
    assert_eq!(
        refused_socket("socket \"tcp1\" bind tcp \"*\" 10093"),
        "socket \"tcp1\" bind tcp = \"*:10093\": already socket \"tcp0\""
    );
}

#[test]
fn a_socket_that_is_not_bound_to_a_udp_or_tcp_address_is_refused() {
    assert_eq!(
        refused_socket("socket \"udp0\" to udp \"*\" 10093"),
        "socket \"udp0\" = \"to\": expected bind"
    );
    assert_eq!(
        refused_socket("socket \"udp0\" bind sctp \"*\" 10093"),
        "socket \"udp0\" bind = \"sctp\": expected udp or tcp"
    );
    assert_eq!(
        refused_socket("socket \"udp0\" bind udp \"kz2x.net\" 10093"),
        "socket \"udp0\" bind udp = \"kz2x.net\": expected an IP address or *"
    );
    assert_eq!(
        refused_socket("socket \"udp0\" bind udp \"*\" 65536"),
        "socket \"udp0\" bind udp = \"65536\": expected an integer from 0 to 65535"
    );
}

#[test]
fn a_socket_of_every_address_has_both_families_and_one_of_an_address_has_its_own() {
    let one = |address: &str| Bind::One(address.parse().unwrap()).families();
    assert_eq!(Bind::Every { port: 10093 }.families(), Families::Both);
    assert_eq!(one("127.0.0.1:10093"), Families::V4);
    assert_eq!(one("[::1]:10093"), Families::V6);
}

#[test]
fn a_second_route_from_anywhere_on_a_socket_is_refused() {
    let anyone = "route \"*\" tcp listen \"tcp0\" \"*\"";
    assert_eq!(
        refused_socket(&format!("channel \"b\" {{ {anyone}; }}\nchannel \"c\" {{ {anyone}; }}")),
        "channel \"c\" route \"*\" socket \"tcp0\" = \"*\": \
         already on channel \"b\" from this socket"
    );
    let input = with_routes("route \"*\" udp \"udp0\" \"*\"");
    assert_eq!(
        refusal(&format!("{input}channel \"c\" {{ route \"*\" udp \"udp0\" \"*\"; }}")),
        "channel \"c\" route \"*\" socket \"udp0\" = \"*\": \
         already on channel \"b\" from this socket"
    );
}

#[test]
fn a_route_from_anywhere_that_names_a_station_is_refused() {
    assert_eq!(
        refused_route("route \"n7lem\" udp \"udp0\" \"*\""),
        "channel \"b\" route = \"n7lem\": \
         a route whose host is \"*\" has no station to name, so its name is \"*\""
    );
}

#[test]
fn a_route_from_anywhere_with_a_port_number_is_refused() {
    assert_eq!(
        refused_route("route \"*\" udp \"udp0\" \"*\" 10093"),
        "channel \"b\" route \"*\" udp = \"10093\": \
         a route whose host is \"*\" has no port number"
    );
}

#[test]
fn a_connection_to_anywhere_is_refused() {
    assert_eq!(
        refused_route("route \"*\" tcp connect \"*\" 10093"),
        "channel \"b\" route \"*\" tcp connect = \"*\": \
         the host is not an IP address or a DNS name"
    );
}
