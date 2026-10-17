// SPDX-License-Identifier: ISC

use urf::packet::identity::File;

use super::plan;

fn check(text: &str) -> String {
    let file = File::parse(text).unwrap();
    plan::describe(file.identity.configure(), file.identity.routes())
}

#[test]
fn check_says_what_apply_sends() {
    assert_eq!(
        check(
            r#"
packetd { address unix "/run/packetd.sock" }
netrom {
    id "KZ2X-1"
    alias "KZ2X"
    route "W2XYZ" port="vhf" quality=192 inp3=#true
}
rose {
    callsign "KZ2X-7"
    address "3100123456"
    address "3100123457"
    route "3100" mask=4 via="K2ABC-7" port="vhf"
}
arngll {
    address "KZ2X"
}
port "vhf" {
    callsign "KZ2X"
    digipeat "WIDE1-1" "RELAY"
}
"#
        ),
        "netrom node KZ2X-1 alias KZ2X\n\
         rose node KZ2X-7 at 3100-123456 3100-123457\n\
         arngll KZ2X\n\
         port vhf callsign KZ2X digipeat WIDE1-1 RELAY\n\
         netrom route W2XYZ port vhf quality 192 inp3\n\
         rose route 3100 mask 4 via K2ABC-7 port vhf\n"
    );
}

#[test]
fn the_digipeater_example_is_its_port() {
    assert_eq!(
        check(include_str!("../../../../docs/packetd/stations/n7lem-1/packetctl.kdl")),
        "port 2m callsign N7LEM-1 digipeat RELAY WIDE1-1\n"
    );
}

#[test]
fn the_kz2x_example_is_its_node_and_routes() {
    assert_eq!(
        check(include_str!("../../../../docs/stationd/stations/kz2x/packetctl.kdl")),
        "netrom node KZ2X alias KZNODE\n\
         rose node KZ2X at 2403-110100\n\
         arngll KZ2X\n\
         netrom route KA5D-7 port udp0 quality 200 inp3\n\
         netrom route HB1BBS port udp0 quality 200\n\
         netrom route KY2D port udp0 quality 200\n\
         netrom route N3HYM port udp0 quality 200\n\
         netrom route KW1U port kw1u quality 200 inp3\n\
         rose route 2403110 mask 7 via KA5D-7 port udp0\n"
    );
}
