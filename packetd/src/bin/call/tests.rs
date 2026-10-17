// SPDX-License-Identifier: ISC

use super::*;

fn ui(via: &[&str]) -> packet::Ui {
    packet::Ui {
        source: id("KZ2X").unwrap(),
        destination: id("W1AW-5").unwrap(),
        via: via.iter().map(|call| (id(call).unwrap(), true)).collect(),
        pid: 0xF0,
        info: bytes::Bytes::new(),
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

fn datagram(relay: Option<packet::Relay>) -> packet::Datagram {
    packet::Datagram {
        source: ham("W1AW").unwrap(),
        destination: ham("N7LEM/1").unwrap(),
        relay,
        payload: bytes::Bytes::new(),
    }
}

#[test]
fn an_arngll_datagram_names_its_relay_and_which_way_it_was_going() {
    let vk2dot = || ham("VK2DOT").unwrap();
    assert_eq!(arngll_shown(&datagram(None)), "ARNGLL W1AW > N7LEM/1");
    assert_eq!(
        arngll_shown(&datagram(Some(packet::Relay::Toward(vk2dot())))),
        "ARNGLL W1AW > N7LEM/1 via VK2DOT outbound"
    );
    assert_eq!(
        arngll_shown(&datagram(Some(packet::Relay::From(vk2dot())))),
        "ARNGLL W1AW > N7LEM/1 via VK2DOT inbound"
    );
}
