// SPDX-License-Identifier: ISC

use super::*;
use crate::session;
use urf::types::station::testing::id;
use urf_protocol::ax25::Modulus;

impl Arrivals {
    /// The next call, if one is waiting.
    pub(crate) fn try_take(&self) -> Option<Incoming> {
        match self.0.try_recv() {
            Ok(Told::Arrived(Arrival::Call(call))) => Some(call),
            Ok(Told::Arrived(Arrival::Packet(_)) | Told::PortChanged(_)) | Err(_) => None,
        }
    }

    pub(crate) fn accept_held(&self) -> Session {
        match self.try_take() {
            Some(Incoming::Held { held, .. }) => {
                held.answer().try_recv().ok().flatten().expect("the held call is answered")
            }
            _ => panic!("a held call"),
        }
    }
}

impl Listeners {
    /// How many listeners are registered.
    pub(crate) fn len(&self) -> usize {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.len()
    }
}

fn call_to(dialled: &str, port: port::Num) -> Incoming {
    let (_attachment, session) = session::attach();
    Incoming::Link {
        key: (id("N7LEM"), id(dialled)),
        port,
        mode: None,
        via: vec![],
        modulus: Modulus::Mod8,
        session,
        on_layer3_link: false,
    }
}

fn key_of(call: &Incoming) -> (station::Id, station::Id) {
    let Incoming::Link { key, .. } = call else {
        panic!("a link");
    };
    *key
}

fn port_of(call: &Incoming) -> port::Num {
    let Incoming::Link { port, .. } = call else {
        panic!("a link");
    };
    *port
}

#[test]
fn nobody_answers_a_call_to_a_callsign_no_one_registered() {
    let listeners = Listeners::new();
    listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    assert!(!listeners.answers(id("W1AW"), port::num(1)));
    assert!(listeners.offer(call_to("W1AW", port::num(1))).is_err());
}

#[test]
fn a_listener_answers_the_callsign_it_registered() {
    let listeners = Listeners::new();
    let (_id, calls) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    assert!(listeners.answers(id("NJ7P"), port::num(1)));
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(calls.try_take().map(|c| key_of(&c).1), Some(id("NJ7P")));
}

fn circuit_to(dialled: &str) -> Incoming {
    Incoming::Circuit {
        port: port::num(1),
        node: id("N7LEM"),
        user: id("N7LEM-5"),
        dialled: id(dialled),
        window: 4,
        neighbor: id("N7LEM"),
        held: crate::served::Held::new(drop).0,
    }
}

#[test]
fn a_circuit_goes_to_a_netrom_listener_and_to_no_other_kind() {
    let listeners = Listeners::new();
    let name = Address::Station(id("NJ7P"));
    let (_ax25, ax25) = listeners.open(Kind::Ax25, name, Ports::Every);
    assert!(listeners.offer(circuit_to("NJ7P")).is_err());
    let (_netrom, netrom) = listeners.open(Kind::Netrom, name, Ports::Every);
    assert!(listeners.offer(circuit_to("NJ7P")).is_ok());
    assert!(matches!(netrom.try_take(), Some(Incoming::Circuit { .. })));
    assert!(ax25.try_take().is_none());
}

#[test]
fn a_listener_bound_to_a_port_ignores_the_others() {
    let listeners = Listeners::new();
    listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::named([port::num(2)]));
    assert!(listeners.answers(id("NJ7P"), port::num(2)));
    assert!(!listeners.answers(id("NJ7P"), port::num(1)));
}

#[test]
fn a_listener_that_names_the_port_is_offered_the_call_before_one_on_every_port() {
    let listeners = Listeners::new();
    let (_every, every) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    let (_only, only) =
        listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::named([port::num(2)]));
    assert!(listeners.offer(call_to("NJ7P", port::num(2))).is_ok());
    assert_eq!(only.try_take().map(|c| port_of(&c)), Some(port::num(2)));
    assert!(every.try_take().is_none());
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(every.try_take().map(|c| port_of(&c)), Some(port::num(1)));
}

#[test]
fn no_ports_named_is_every_port() {
    assert_eq!(Ports::named([]), Ports::Every);
    assert_eq!(
        Ports::named([port::num(2), port::num(1)]),
        Ports::Only([port::num(1), port::num(2)].into_iter().collect())
    );
}

#[test]
fn a_removed_listener_stops_answering() {
    let listeners = Listeners::new();
    let (listener, _calls) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    assert!(listeners.answers(id("NJ7P"), port::num(1)));
    assert!(listeners.remove(listener));
    assert!(!listeners.answers(id("NJ7P"), port::num(1)));
    assert_eq!(listeners.len(), 0);
    // Removing it twice is not an error the caller can act on.
    assert!(!listeners.remove(listener));
}

#[test]
fn a_call_waiting_when_its_listener_is_closed_is_refused() {
    let listeners = Listeners::new();
    let (listener, calls) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    let (attachment, session) = session::attach();
    let call = Incoming::Link {
        key: (id("N7LEM"), id("NJ7P")),
        port: port::num(1),
        mode: None,
        via: vec![],
        modulus: Modulus::Mod8,
        session,
        on_layer3_link: false,
    };
    assert!(listeners.offer(call).is_ok());
    assert!(listeners.remove(listener));
    calls.close();

    assert!(calls.try_take().is_none());
    assert!(attachment.gone());
}

fn open(callsign: &str) -> Address {
    Address::Callsign(id(callsign).callsign())
}

fn rose_call(called: &str, callsign: &str) -> Incoming {
    Incoming::Rose {
        port: port::num(1),
        called: x121(called),
        callsign: id(callsign),
        calling: x121("5050-294455"),
        user: id("VK2DOT"),
        via: vec![],
        neighbor: id("VK2DOT"),
        held: crate::served::Held::new(drop).0,
    }
}

fn x121(address: &str) -> rose::Address {
    rose::Address::parse_str(address).unwrap()
}

#[test]
fn an_open_ssid_answers_every_ssid_of_its_callsign_and_no_other_callsign() {
    let listeners = Listeners::new();
    let (_id, calls) = listeners.open(Kind::Ax25, open("NJ7P"), Ports::Every);
    assert!(listeners.answers(id("NJ7P-9"), port::num(1)));
    assert!(!listeners.answers(id("NJ7Q-9"), port::num(1)));
    assert!(listeners.offer(call_to("NJ7P-9", port::num(1))).is_ok());
    assert_eq!(calls.try_take().map(|c| key_of(&c).1), Some(id("NJ7P-9")));
    assert!(listeners.answers_at(Kind::Ax25, Called::Station(id("NJ7P-9"))));
}

#[test]
fn a_named_ssid_is_offered_the_call_before_an_open_one_though_the_open_one_names_the_port() {
    let listeners = Listeners::new();
    let on_two = Ports::named([port::num(2)]);
    let (_open, open) = listeners.open(Kind::Ax25, open("NJ7P"), on_two);
    let (_named, named) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P-7")), Ports::Every);
    assert!(listeners.offer(call_to("NJ7P-7", port::num(2))).is_ok());
    assert!(named.try_take().is_some());
    assert!(listeners.offer(call_to("NJ7P-8", port::num(2))).is_ok());
    assert!(open.try_take().is_some());
}

#[test]
fn a_call_over_the_loopback_reaches_a_listener_on_any_port() {
    let listeners = Listeners::new();
    let on_two = Ports::named([port::num(2)]);
    let (_id, calls) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), on_two);
    assert!(listeners.offer(call_to("NJ7P", port::LOCAL)).is_ok());
    assert_eq!(calls.try_take().map(|c| port_of(&c)), Some(port::LOCAL));
}

#[test]
fn a_listener_whose_queue_is_gone_takes_no_call_from_another() {
    let listeners = Listeners::new();
    let name = Address::Station(id("NJ7P"));
    drop(listeners.open(Kind::Ax25, name, Ports::Every));
    let (_id, calls) = listeners.open(Kind::Ax25, name, Ports::Every);
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert!(calls.try_take().is_some());
}

#[test]
fn a_rose_name_is_its_address_and_its_callsign() {
    let listeners = Listeners::new();
    let name = Address::Rose { address: x121("3100-201555"), callsign: id("NJ7P-3") };
    let (_id, calls) = listeners.open(Kind::Rose, name, Ports::Every);
    assert!(listeners.offer(rose_call("3100-201555", "NJ7P-4")).is_err());
    assert!(listeners.offer(rose_call("3100-201556", "NJ7P-3")).is_err());
    assert!(calls.try_take().is_none());
    assert!(listeners.offer(rose_call("3100-201555", "NJ7P-3")).is_ok());
    assert!(calls.try_take().is_some());
}

#[test]
fn a_name_is_answered_for_in_its_own_protocol_alone() {
    let listeners = Listeners::new();
    listeners.open(Kind::Netrom, Address::Station(id("NJ7P-2")), Ports::Every);
    assert!(listeners.answers_at(Kind::Netrom, Called::Station(id("NJ7P-2"))));
    assert!(!listeners.answers_at(Kind::Ax25, Called::Station(id("NJ7P-2"))));
}
