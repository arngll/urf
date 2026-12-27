// SPDX-License-Identifier: ISC

use super::*;
use urf::monitor::Hop;
use urf::station::testing::id;

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn at() -> jiff::Timestamp {
    "2026-12-16T12:00:00Z".parse().unwrap()
}

fn ui(via: &[&str]) -> ax25::wire::Received {
    ax25::wire::Received {
        port: vhf(),
        at: at(),
        source: id("KZ2X"),
        destination: id("W1AW-5"),
        via: via.iter().map(|call| Hop { id: id(call), repeated: true }).collect(),
        pid: 0xF0,
        command: true,
        poll: false,
        info: Bytes::new(),
        reception: None,
    }
}

#[test]
fn a_datagram_names_its_stations_as_they_are_written() {
    assert_eq!(ax25_shown(&ui(&["N7LEM"])), "AX.25 KZ2X > W1AW-5 via N7LEM pid 0xf0");
}

#[test]
fn a_datagram_with_no_digipeaters_names_its_two_ends() {
    assert_eq!(ax25_shown(&ui(&[])), "AX.25 KZ2X > W1AW-5 pid 0xf0");
}

fn packet(relayed: Option<arngll::wire::Relayed>) -> arngll::wire::Received {
    arngll::wire::Received {
        port: vhf(),
        at: at(),
        source: ham("W1AW").unwrap(),
        destination: arngll::wire::Destination::Station(ham("N7LEM/1").unwrap()),
        relayed,
        payload: Bytes::new(),
        reception: None,
        protocol: None,
    }
}

#[test]
fn an_arngll_datagram_names_its_relay_and_which_way_it_was_going() {
    let through = |direction| {
        let relayed = arngll::wire::Relayed { relay: ham("VK2DOT").unwrap(), direction };
        arngll_shown(&packet(Some(relayed)))
    };
    assert_eq!(arngll_shown(&packet(None)), "ARNGLL W1AW > N7LEM/1");
    assert_eq!(
        through(Some(arngll::wire::Direction::TowardRelay)),
        "ARNGLL W1AW > N7LEM/1 via VK2DOT, toward relay"
    );
    assert_eq!(
        through(Some(arngll::wire::Direction::FromRelay)),
        "ARNGLL W1AW > N7LEM/1 via VK2DOT, from relay"
    );
    assert_eq!(through(None), "ARNGLL W1AW > N7LEM/1 via VK2DOT");
}

#[test]
fn an_arngll_datagram_for_everyone_says_so() {
    let destination = arngll::wire::Destination::AllStations;
    let everyone = arngll::wire::Received { destination, ..packet(None) };
    assert_eq!(arngll_shown(&everyone), "ARNGLL W1AW > all stations");
}

#[test]
fn an_arngll_datagram_for_a_group_says_which() {
    let group = urf::arngll::Group::Ipv6([0, 0, 0, 0, 0, 0, 1]);
    let destination = arngll::wire::Destination::Group(group);
    let some = arngll::wire::Received { destination, ..packet(None) };
    assert_eq!(arngll_shown(&some), "ARNGLL W1AW > group FA01");
}

#[test]
fn what_came_of_an_arngll_datagram_is_said() {
    let sent = |acknowledged, tries| {
        arngll_sent("N7LEM", &vhf(), arngll::wire::Sent { acknowledged, tries })
    };
    assert_eq!(sent(true, 2), "acknowledged by N7LEM on port vhf, try 2");
    assert_eq!(sent(false, 3), "no acknowledgment from N7LEM after 3 tries");
    assert_eq!(sent(false, 1), "sent to N7LEM on port vhf, unacknowledged");
}

fn asked(words: &str) -> Result<Command, String> {
    let args = Args::try_parse_from(["call"].into_iter().chain(words.split(' '))).unwrap();
    args.command().map_err(|refused| refused.to_string())
}

#[test]
fn a_call_is_placed_over_the_protocol_named() {
    let call = |to| Command::Call { station: "N7LEM".into(), to, send: None, seconds: 10 };
    assert_eq!(
        asked("N7LEM --from KZ2X --port vhf --via RELAY"),
        Ok(call(Dial::Ax25 {
            from: ax25::wire::Name::calls_only(id("KZ2X"), vec![vhf()]),
            dial: ax25::wire::Dial {
                destination: id("N7LEM"),
                ssid: None,
                via: Path::new(vec![id("RELAY")]).unwrap(),
                port: Some(vhf()),
                mode: None,
                options: Settings::default(),
                behalf: None,
            },
        }))
    );
    assert_eq!(
        asked("N7LEM --from KZ2X --protocol netrom"),
        Ok(call(Dial::Netrom { name: id("N7LEM"), user: id("KZ2X") }))
    );
}

#[test]
fn what_cannot_be_asked_is_refused() {
    let refused = |words| asked(words).unwrap_err();
    assert_eq!(
        refused("N7LEM --from KZ2X --msg hi"),
        "--msg needs --port: a datagram goes out on one port"
    );
    assert_eq!(
        refused("N7LEM --from KZ2X --port vhf --msg hi --protocol rose"),
        "a datagram goes by AX.25 or ARNGLL; NET/ROM, INP3 and ROSE are circuits"
    );
    assert_eq!(
        refused("N7LEM --from KZ2X --protocol arngll"),
        "ARNGLL has no connected mode: use --msg or --recv"
    );
    let hops = " --via RELAY".repeat(9);
    assert_eq!(refused(&format!("N7LEM --from KZ2X{hops}")), "9 digipeaters: 8 is the most");
}

#[test]
fn a_reset_and_a_loss_on_a_call_are_shown_and_nothing_else_is() {
    let line = |text: &str| Some(text.to_owned());
    let reset = packet::Received::<Ax25>::Reset(ax25::wire::Restarted::FrameReject);
    assert_eq!(shown(&reset), line("*** Reset (frame reject); text may be missing."));
    let lost = packet::Received::<Ax25>::Lost(ax25::wire::Lost::Decompression);
    assert_eq!(shown(&lost), line("*** Text was lost (decompression failed)."));

    let reset = packet::Received::<Rose>::Reset(x25::Cause { cause: 5, diagnostic: 9 });
    assert_eq!(shown(&reset), line("*** Reset (cause 5 diagnostic 9); text may be missing."));
    let lost = packet::Received::<Netrom>::Lost(netrom::wire::Lost::Reassembly);
    assert_eq!(shown(&lost), line("*** Text was lost (reassembly failed)."));

    let data = packet::Received::<Ax25>::Packet(Bytes::from_static(b"73"));
    assert_eq!(shown(&data), None);
}
