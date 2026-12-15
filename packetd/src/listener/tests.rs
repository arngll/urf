// SPDX-License-Identifier: ISC

use super::*;
use crate::session;
use urf::types::station::testing::id;
use urf_protocol::ax25::Modulus;

impl Calls {
    /// The next call, if one is waiting.
    pub(crate) fn try_take(&self) -> Option<Incoming> {
        self.0.try_recv().ok()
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

fn backlog(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn call_to(dialled: &str, port: port::Num) -> Incoming {
    let (_attachment, session) = session::attach();
    Incoming::Link {
        key: (id("N7LEM"), id(dialled)),
        port,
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
    listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(!listeners.answers(id("W1AW"), port::num(1)));
    assert!(listeners.offer(call_to("W1AW", port::num(1))).is_err());
}

#[test]
fn a_listener_answers_the_callsign_it_registered() {
    let listeners = Listeners::new();
    let (_id, calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(listeners.answers(id("NJ7P"), port::num(1)));
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(calls.try_take().map(|c| key_of(&c).1), Some(id("NJ7P")));
}

#[test]
fn calls_waiting_are_counted_even_while_an_accept_waits_for_one() {
    use std::future::Future;
    let listeners = Listeners::new();
    let (_id, calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    let mut pending = std::pin::pin!(calls.take());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(pending.as_mut().poll(&mut cx).is_pending());
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(calls.waiting(), 1, "an accept waiting takes nothing from the count");
    assert!(pending.as_mut().poll(&mut cx).is_ready());
    assert_eq!(calls.waiting(), 0);
}

fn circuit_to(dialled: &str, by_inp3: bool) -> Incoming {
    let (_attachment, session) = session::attach();
    Incoming::Circuit {
        port: port::num(1),
        node: id("N7LEM"),
        user: id("N7LEM-5"),
        dialled: id(dialled),
        window: 4,
        neighbor: id("N7LEM"),
        by_inp3,
        session: Answer::Up(session),
    }
}

fn route_of(call: &Incoming) -> bool {
    let Incoming::Circuit { by_inp3, .. } = call else {
        panic!("a circuit");
    };
    *by_inp3
}

#[test]
fn a_circuit_goes_to_the_listener_of_its_routes_kind_first_and_the_other_kind_serves_it_too() {
    let listeners = Listeners::new();
    let (_n, netrom) =
        listeners.register(Kind::Netrom, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    let (_i, inp3) =
        listeners.register(Kind::Inp3, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(listeners.offer(circuit_to("NJ7P", true)).is_ok());
    assert_eq!(inp3.try_take().map(|c| route_of(&c)), Some(true));
    assert!(netrom.try_take().is_none());
    assert!(listeners.offer(circuit_to("NJ7P", false)).is_ok());
    assert_eq!(netrom.try_take().map(|c| route_of(&c)), Some(false));
    assert!(inp3.try_take().is_none());

    // Only an INP3 listener: a circuit routed by NET/ROM is still
    // served, and says so.
    let alone = Listeners::new();
    let (_i, inp3) =
        alone.register(Kind::Inp3, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(alone.offer(circuit_to("NJ7P", false)).is_ok());
    assert_eq!(inp3.try_take().map(|c| route_of(&c)), Some(false));
    // An AX.25 listener is no listener for a circuit.
    let ax25 = Listeners::new();
    ax25.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(ax25.offer(circuit_to("NJ7P", true)).is_err());
}

#[test]
fn a_wildcard_listener_answers_whatever_is_dialled() {
    let listeners = Listeners::new();
    let (_id, calls) = listeners.register(Kind::Ax25, Address::Any, Ports::Every, backlog(4));
    assert!(listeners.answers(id("W1AW"), port::num(4)));
    assert!(listeners.offer(call_to("W1AW", port::num(4))).is_ok());
    assert_eq!(calls.try_take().map(|c| key_of(&c).1), Some(id("W1AW")));
}

#[test]
fn a_listener_bound_to_a_port_ignores_the_others() {
    let listeners = Listeners::new();
    listeners.register(
        Kind::Ax25,
        Address::Station(id("NJ7P")),
        Ports::named([port::num(2)]),
        backlog(4),
    );
    assert!(listeners.answers(id("NJ7P"), port::num(2)));
    assert!(!listeners.answers(id("NJ7P"), port::num(1)));
}

#[test]
fn a_listener_that_names_the_address_is_offered_the_call_before_one_that_answers_anything() {
    let listeners = Listeners::new();
    let (_any, any) = listeners.register(Kind::Ax25, Address::Any, Ports::Every, backlog(4));
    let (_own, own) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(own.try_take().map(|c| key_of(&c).1), Some(id("NJ7P")));
    assert!(any.try_take().is_none(), "the wildcard registered first does not shadow it");
    // What nobody names goes to the wildcard.
    assert!(listeners.offer(call_to("W1AW", port::num(1))).is_ok());
    assert_eq!(any.try_take().map(|c| key_of(&c).1), Some(id("W1AW")));
}

#[test]
fn a_listener_that_names_the_port_is_offered_the_call_before_one_on_every_port() {
    let listeners = Listeners::new();
    let (_every, every) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    let (_only, only) = listeners.register(
        Kind::Ax25,
        Address::Station(id("NJ7P")),
        Ports::named([port::num(2)]),
        backlog(4),
    );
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
fn a_full_backlog_refuses_rather_than_queueing_without_bound() {
    let listeners = Listeners::new();
    let (_id, _calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(1));
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    // The one slot is taken and nobody has accepted it yet.
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_err());
}

#[test]
fn a_removed_listener_stops_answering() {
    let listeners = Listeners::new();
    let (listener, _calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    assert!(listeners.answers(id("NJ7P"), port::num(1)));
    assert!(listeners.remove(listener));
    assert!(!listeners.answers(id("NJ7P"), port::num(1)));
    assert_eq!(listeners.len(), 0);
    // Removing it twice is not an error the caller can act on.
    assert!(!listeners.remove(listener));
}

#[test]
fn a_call_waiting_when_its_listener_is_removed_is_refused_though_an_accept_holds_its_queue() {
    let listeners = Listeners::new();
    let (listener, calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    let (attachment, session) = session::attach();
    let call = Incoming::Link {
        key: (id("N7LEM"), id("NJ7P")),
        port: port::num(1),
        via: vec![],
        modulus: Modulus::Mod8,
        session,
        on_layer3_link: false,
    };
    assert!(listeners.offer(call).is_ok());
    let pending_accept = calls.clone();

    assert!(listeners.remove(listener));
    calls.close();

    assert!(pending_accept.try_take().is_none());
    assert!(attachment.gone());
}

#[tokio::test]
async fn an_accept_waiting_when_its_listener_is_removed_takes_nothing() {
    let listeners = Listeners::new();
    let (listener, calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, backlog(4));
    let pending_accept = calls.clone();
    assert!(listeners.remove(listener));
    calls.close();
    assert!(pending_accept.take().await.is_none());
}

#[test]
fn a_rose_call_taken_names_the_callsign_called_at_the_address() {
    let (_attachment, session) = session::attach();
    let x121 = |digits: &str| rose::Address::parse_str(digits).unwrap();
    let taken = Incoming::Rose {
        port: port::num(1),
        called: x121("2043651001"),
        callsign: id("NJ7P-3"),
        calling: x121("5050123456"),
        user: id("VK2DOT"),
        via: vec![],
        neighbor: id("VK2DOT"),
        session: Answer::Up(session),
    }
    .taken();
    assert_eq!(
        (taken.local, taken.called, taken.remote, taken.user),
        (
            Address::X121(x121("2043651001")),
            Some(id("NJ7P-3")),
            Address::X121(x121("5050123456")),
            Some(id("VK2DOT"))
        )
    );
}

fn open(callsign: &str) -> Address {
    Address::Callsign(id(callsign).callsign())
}

fn rose_call(called: &str, callsign: &str) -> Incoming {
    let (_attachment, session) = session::attach();
    Incoming::Rose {
        port: port::num(1),
        called: x121(called),
        callsign: id(callsign),
        calling: x121("5050-294455"),
        user: id("VK2DOT"),
        via: vec![],
        neighbor: id("VK2DOT"),
        session: Answer::Up(session),
    }
}

fn x121(address: &str) -> rose::Address {
    rose::Address::parse_str(address).unwrap()
}

#[test]
fn an_open_ssid_answers_every_ssid_of_its_callsign_and_no_other_callsign() {
    let listeners = Listeners::new();
    let (_id, calls) = listeners.register(Kind::Ax25, open("NJ7P"), Ports::Every, backlog(4));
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
    let (_open, open) = listeners.register(Kind::Ax25, open("NJ7P"), on_two, backlog(4));
    let (_named, named) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P-7")), Ports::Every, backlog(4));
    assert!(listeners.offer(call_to("NJ7P-7", port::num(2))).is_ok());
    assert!(named.try_take().is_some());
    assert!(listeners.offer(call_to("NJ7P-8", port::num(2))).is_ok());
    assert!(open.try_take().is_some());
}

#[test]
fn a_full_backlog_refuses_and_does_not_pass_the_call_to_a_less_specific_listener() {
    let listeners = Listeners::new();
    let (_open, open) = listeners.register(Kind::Ax25, open("NJ7P"), Ports::Every, backlog(4));
    let (_named, _calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P-7")), Ports::Every, backlog(1));
    assert!(listeners.offer(call_to("NJ7P-7", port::num(1))).is_ok());
    assert!(listeners.offer(call_to("NJ7P-7", port::num(1))).is_err());
    assert!(open.try_take().is_none());
}

#[test]
fn a_call_over_the_loopback_reaches_a_listener_on_any_port() {
    let listeners = Listeners::new();
    let on_two = Ports::named([port::num(2)]);
    let (_id, calls) =
        listeners.register(Kind::Ax25, Address::Station(id("NJ7P")), on_two, backlog(4));
    assert!(listeners.offer(call_to("NJ7P", port::LOCAL)).is_ok());
    assert_eq!(calls.try_take().map(|c| port_of(&c)), Some(port::LOCAL));
}

#[test]
fn a_listener_whose_queue_is_gone_takes_no_call_from_another() {
    let listeners = Listeners::new();
    let name = Address::Station(id("NJ7P"));
    drop(listeners.register(Kind::Ax25, name, Ports::Every, backlog(4)));
    let (_id, calls) = listeners.register(Kind::Ax25, name, Ports::Every, backlog(4));
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert!(calls.try_take().is_some());
}

#[test]
fn a_rose_name_is_its_address_and_its_callsign() {
    let listeners = Listeners::new();
    let name = Address::Rose { address: x121("3100-201555"), callsign: id("NJ7P-3") };
    let (_id, calls) = listeners.register(Kind::Rose, name, Ports::Every, backlog(4));
    assert!(listeners.offer(rose_call("3100-201555", "NJ7P-4")).is_err());
    assert!(listeners.offer(rose_call("3100-201556", "NJ7P-3")).is_err());
    assert!(calls.try_take().is_none());
    assert!(listeners.offer(rose_call("3100-201555", "NJ7P-3")).is_ok());
    assert!(calls.try_take().is_some());
}

#[test]
fn a_name_is_answered_for_in_its_own_protocol_alone() {
    let listeners = Listeners::new();
    listeners.register(Kind::Netrom, Address::Station(id("NJ7P-2")), Ports::Every, backlog(4));
    assert!(listeners.answers_at(Kind::Netrom, Called::Station(id("NJ7P-2"))));
    assert!(!listeners.answers_at(Kind::Ax25, Called::Station(id("NJ7P-2"))));
}
