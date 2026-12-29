// SPDX-License-Identifier: ISC

use super::*;
use crate::session;
use bytes::Bytes;
use urf::station::testing::id;
use urf_protocol::ax25::Modulus;

impl Arrivals {
    /// The next call, if one is waiting.
    pub(crate) fn try_take(&self) -> Option<Incoming> {
        match self.0.try_recv() {
            Ok(Told::Arrived(Arrival::Call(call))) => Some(call),
            Ok(Told::Arrived(Arrival::Packet(_) | Arrival::Datagram(_)) | Told::PortChanged(_))
            | Err(_) => None,
        }
    }

    pub(crate) fn try_datagram(&self) -> Option<netrom::wire::Received> {
        match self.0.try_recv() {
            Ok(Told::Arrived(Arrival::Datagram(datagram))) => Some(datagram),
            Ok(_) | Err(_) => None,
        }
    }

    pub(crate) fn try_packet(&self) -> Option<ax25::wire::Received> {
        match self.0.try_recv() {
            Ok(Told::Arrived(Arrival::Packet(packet))) => Some(packet),
            Ok(Told::Arrived(Arrival::Call(_) | Arrival::Datagram(_)) | Told::PortChanged(_))
            | Err(_) => None,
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

impl Arrivals<arngll::wire::Received> {
    pub(crate) fn try_arngll(&self) -> Option<arngll::wire::Received> {
        match self.0.try_recv() {
            Ok(Told::Arrived(packet)) => Some(packet),
            Ok(Told::PortChanged(_)) | Err(_) => None,
        }
    }
}

impl Listeners {
    pub(crate) fn open(&self, kind: Kind, address: Address, ports: Ports) -> (Id, Arrivals) {
        self.open_taking(kind, address, ports, Takes::Rest)
    }

    pub(crate) fn open_taking(
        &self,
        kind: Kind,
        address: Address,
        ports: Ports,
        takes: Takes,
    ) -> (Id, Arrivals) {
        let id = self.bind(kind, address, ports, takes);
        (id, self.listen(id).expect("nobody else listens on it"))
    }

    /// How many listeners are registered.
    pub(crate) fn len(&self) -> usize {
        let table = self.registered.read();
        table.listeners.len()
    }
}

fn call_to(dialled: &str, port: port::Num) -> Incoming {
    let (_attachment, session) = session::attach();
    Incoming::Link {
        key: LinkKey::between(port, "N7LEM", dialled),
        mode: None,
        via: vec![],
        modulus: Modulus::Mod8,
        session,
        rides_link: false,
        pid: ax25::wire::ClientPid::TEXT,
    }
}

fn only(pids: &[u8]) -> Takes {
    Takes::Only(Listing { octets: pids.iter().copied().collect(), peers: vec![] })
}

fn ui(to: &str, pid: u8) -> ax25::wire::Received {
    ax25::wire::testing::received(id("N7LEM"), id(to), pid)
}

fn heard(arrivals: &Arrivals) -> Option<(station::Id, u8)> {
    arrivals.try_packet().map(|packet| (packet.destination, packet.pid))
}

#[test]
fn a_ui_frame_goes_to_the_endpoint_that_lists_its_pid() {
    let listeners = Listeners::new();
    let seven = Address::Station(id("KZ2X-7"));
    let (_, text) = listeners.open(Kind::Ax25, seven, Ports::Every);
    let (_, ip) = listeners.open_taking(Kind::Ax25, seven, Ports::Every, only(&[0xCC, 0xCD]));
    listeners.deliver(ui("KZ2X-7", 0xCC), port::num(1));
    assert_eq!(heard(&ip), Some((id("KZ2X-7"), 0xCC)));
    assert_eq!(heard(&text), None);
    listeners.deliver(ui("KZ2X-7", 0xF0), port::num(1));
    assert_eq!(heard(&text), Some((id("KZ2X-7"), 0xF0)));
    assert_eq!(heard(&ip), None);
}

#[test]
fn a_pid_is_listed_at_the_address_and_on_the_ports_of_the_endpoint_that_lists_it() {
    let listeners = Listeners::new();
    let seven = Address::Station(id("KZ2X-7"));
    let first = Ports::Only([port::num(1)].into());
    let (listed, _ip) = listeners.open_taking(Kind::Ax25, seven, first, only(&[0xCC]));
    let (_, _text) = listeners.open(Kind::Ax25, seven, Ports::Every);
    let lists = |call, port, pid| {
        listeners.lists(id(call), port, ax25::wire::ClientPid::try_from(pid).unwrap())
    };
    assert!(lists("KZ2X-7", port::num(1), 0xCC));
    assert!(lists("KZ2X-7", port::LOCAL, 0xCC));
    assert!(!lists("KZ2X-7", port::num(2), 0xCC));
    assert!(!lists("KZ2X-7", port::num(1), 0xCD));
    assert!(!lists("KZ2X-8", port::num(1), 0xCC));
    assert!(listeners.remove(listed));
    assert!(!lists("KZ2X-7", port::num(1), 0xCC));
}

#[test]
fn the_pid_is_looked_at_before_the_address() {
    let listeners = Listeners::new();
    let any = Address::Callsign(id("KZ2X").callsign());
    let (_, ip) = listeners.open_taking(Kind::Ax25, any, Ports::Every, only(&[0xCC]));
    let (_, text) = listeners.open(Kind::Ax25, Address::Station(id("KZ2X-7")), Ports::Every);
    listeners.deliver(ui("KZ2X-7", 0xCC), port::num(1));
    assert_eq!(heard(&ip), Some((id("KZ2X-7"), 0xCC)));
    assert_eq!(heard(&text), None);
}

#[test]
fn a_ui_frame_whose_pid_is_listed_for_another_address_goes_to_the_endpoint_that_lists_none() {
    let listeners = Listeners::new();
    let qst = Address::Station(id("QST"));
    let (_, ip) = listeners.open_taking(Kind::Ax25, qst, Ports::Every, only(&[0xCC]));
    let (_, text) = listeners.open(Kind::Ax25, Address::Station(id("KZ2X-7")), Ports::Every);
    listeners.deliver(ui("KZ2X-7", 0xCC), port::num(1));
    assert_eq!(heard(&text), Some((id("KZ2X-7"), 0xCC)));
    assert_eq!(heard(&ip), None);
}

#[test]
fn a_ui_frame_under_a_pid_of_packetds_goes_to_the_endpoint_that_lists_none() {
    let listeners = Listeners::new();
    let (_, nodes) = listeners.open(Kind::Ax25, Address::Station(id("NODES")), Ports::Every);
    listeners.deliver(ui("NODES", 0xCF), port::num(1));
    assert_eq!(heard(&nodes), Some((id("NODES"), 0xCF)));
}

#[test]
fn a_listed_endpoint_not_listened_on_keeps_its_pid_from_the_endpoint_that_lists_none() {
    let listeners = Listeners::new();
    let seven = Address::Station(id("KZ2X-7"));
    let (_, text) = listeners.open(Kind::Ax25, seven, Ports::Every);
    listeners.bind(Kind::Ax25, seven, Ports::Every, only(&[0xCC]));
    listeners.deliver(ui("KZ2X-7", 0xCC), port::num(1));
    assert_eq!(heard(&text), None);
}

#[test]
fn a_call_rings_no_endpoint_that_lists_pids() {
    let listeners = Listeners::new();
    let seven = Address::Station(id("KZ2X-7"));
    let (_, ip) = listeners.open_taking(Kind::Ax25, seven, Ports::Every, only(&[0xCC]));
    assert_eq!(listeners.answers(id("KZ2X-7"), port::num(1)), Err(NotTaken::Refused));
    assert!(listeners.offer(call_to("KZ2X-7", port::num(1))).is_err());
    assert!(ip.try_take().is_none());
}

fn key_of(call: &Incoming) -> LinkKey {
    let Incoming::Link { key, .. } = call else {
        panic!("a link");
    };
    *key
}

#[test]
fn nobody_answers_a_call_to_a_callsign_no_one_registered() {
    let listeners = Listeners::new();
    listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    assert_eq!(listeners.answers(id("W1AW"), port::num(1)), Err(NotTaken::Refused));
    assert!(listeners.offer(call_to("W1AW", port::num(1))).is_err());
}

#[test]
fn a_listener_answers_the_callsign_it_registered() {
    let listeners = Listeners::new();
    let (_id, calls) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    assert_eq!(listeners.answers(id("NJ7P"), port::num(1)), Ok(()));
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(calls.try_take().map(|c| key_of(&c).local), Some(id("NJ7P")));
}

fn circuit_to(dialled: &str) -> Incoming {
    Incoming::Circuit {
        node: id("N7LEM"),
        user: id("N7LEM-5"),
        dialled: id(dialled),
        window: 4,
        through: LinkKey::between(port::num(1), "N7LEM", "NJ7P"),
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
    assert_eq!(listeners.answers(id("NJ7P"), port::num(2)), Ok(()));
    assert_eq!(listeners.answers(id("NJ7P"), port::num(1)), Err(NotTaken::Refused));
}

#[test]
fn a_listener_that_names_the_port_is_offered_the_call_before_one_on_every_port() {
    let listeners = Listeners::new();
    let (_every, every) = listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every);
    let (_only, only) =
        listeners.open(Kind::Ax25, Address::Station(id("NJ7P")), Ports::named([port::num(2)]));
    assert!(listeners.offer(call_to("NJ7P", port::num(2))).is_ok());
    assert_eq!(only.try_take().map(|c| key_of(&c).port), Some(port::num(2)));
    assert!(every.try_take().is_none());
    assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
    assert_eq!(every.try_take().map(|c| key_of(&c).port), Some(port::num(1)));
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
    assert_eq!(listeners.answers(id("NJ7P"), port::num(1)), Ok(()));
    assert!(listeners.remove(listener));
    assert_eq!(listeners.answers(id("NJ7P"), port::num(1)), Err(NotTaken::Refused));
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
        key: LinkKey::between(port::num(1), "N7LEM", "NJ7P"),
        mode: None,
        via: vec![],
        modulus: Modulus::Mod8,
        session,
        rides_link: false,
        pid: ax25::wire::ClientPid::TEXT,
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
    rose_call_with(called, callsign, &[])
}

fn rose_call_with(called: &str, callsign: &str, user_data: &[u8]) -> Incoming {
    rose_call_to(called, Some(id(callsign)), user_data)
}

fn rose_call_to(called: &str, ax25: Option<station::Id>, user_data: &[u8]) -> Incoming {
    Incoming::Rose {
        called: x121(called),
        ax25,
        calling: x121("5050-294455"),
        user: Some(id("VK2DOT")),
        via: vec![],
        called_via: vec![],
        through: LinkKey::between(port::num(1), "VK2DOT", "NJ7P"),
        lci: urf::rose::codec::packet::Lci::ZERO,
        random_number: None,
        held: crate::served::Held::new(drop).0,
        user_data: urf::rose::wire::UserData::new(Bytes::copy_from_slice(user_data)).unwrap(),
    }
}

fn rose_at(address: &str, callsign: Option<&str>) -> Address {
    Address::Rose { address: x121(address), ax25: callsign.map(id) }
}

fn rung_as(calls: &Arrivals) -> Option<station::Id> {
    match calls.try_take()? {
        Incoming::Rose { ax25, .. } => ax25,
        _ => panic!("a ROSE call"),
    }
}

fn rung<'a>(endpoints: &[(&'a str, &Arrivals)]) -> Vec<&'a str> {
    endpoints
        .iter()
        .filter(|(_, calls)| calls.try_take().is_some())
        .map(|(name, _)| *name)
        .collect()
}

fn x121(address: &str) -> rose::Address {
    address.parse().unwrap()
}

#[test]
fn an_open_ssid_answers_every_ssid_of_its_callsign_and_no_other_callsign() {
    let listeners = Listeners::new();
    let (_id, calls) = listeners.open(Kind::Ax25, open("NJ7P"), Ports::Every);
    assert_eq!(listeners.answers(id("NJ7P-9"), port::num(1)), Ok(()));
    assert_eq!(listeners.answers(id("NJ7Q-9"), port::num(1)), Err(NotTaken::Refused));
    assert!(listeners.offer(call_to("NJ7P-9", port::num(1))).is_ok());
    assert_eq!(calls.try_take().map(|c| key_of(&c).local), Some(id("NJ7P-9")));
    assert!(listeners.answers_at(Kind::Ax25, Called::Station(id("NJ7P-9"))));
}

#[test]
fn an_open_ssid_answers_nothing_at_an_address_a_network_layer_keeps() {
    let listeners = Listeners::new();
    let vhf = port::num(1);
    let (_id, calls) = listeners.open(Kind::Ax25, open("KZ2X"), Ports::Every);
    listeners.keep([(id("KZ2X-3"), Owner::Flexnet)].into());
    assert_eq!(listeners.keeper_of(id("KZ2X-3")), Some(Owner::Flexnet));
    assert_eq!(listeners.answers(id("KZ2X-3"), vhf), Err(NotTaken::Refused));
    assert!(!listeners.answers_at(Kind::Ax25, Called::Station(id("KZ2X-3"))));
    assert_eq!(listeners.offer(call_to("KZ2X-3", vhf)), Err(NotTaken::Refused));
    listeners.deliver(ui("KZ2X-3", 0xF0), vhf);
    assert!(calls.try_take().is_none());

    assert_eq!(listeners.keeper_of(id("KZ2X-4")), None);
    assert_eq!(listeners.offer(call_to("KZ2X-4", vhf)), Ok(()));
    listeners.keep(BTreeMap::new());
    assert_eq!(listeners.offer(call_to("KZ2X-3", vhf)), Ok(()));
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
    assert_eq!(calls.try_take().map(|c| key_of(&c).port), Some(port::LOCAL));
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
    let name = Address::Rose { address: x121("3100-201555"), ax25: Some(id("NJ7P-3")) };
    let (_id, calls) = listeners.open(Kind::Rose, name, Ports::Every);
    assert!(listeners.offer(rose_call("3100-201555", "NJ7P-4")).is_err());
    assert!(listeners.offer(rose_call("3100-201556", "NJ7P-3")).is_err());
    assert!(calls.try_take().is_none());
    assert!(listeners.offer(rose_call("3100-201555", "NJ7P-3")).is_ok());
    assert!(calls.try_take().is_some());
}

#[test]
fn a_rose_call_to_a_callsign_an_endpoint_names_goes_to_it_though_one_names_the_address_alone() {
    let listeners = Listeners::new();
    let (_any, any) = listeners.open(Kind::Rose, rose_at("3100-201555", None), Ports::Every);
    let named = rose_at("3100-201555", Some("NJ7P-3"));
    let (_named, named) = listeners.open(Kind::Rose, named, Ports::Every);
    assert_eq!(listeners.offer(rose_call("3100-201555", "NJ7P-3")), Ok(()));
    assert_eq!((rung_as(&named), rung_as(&any)), (Some(id("NJ7P-3")), None));
}

#[test]
fn a_rose_call_to_any_other_callsign_goes_to_the_endpoint_naming_the_address_alone() {
    let listeners = Listeners::new();
    let (_any, any) = listeners.open(Kind::Rose, rose_at("3100-201555", None), Ports::Every);
    let named = rose_at("3100-201555", Some("NJ7P-3"));
    let (_named, named) = listeners.open(Kind::Rose, named, Ports::Every);
    assert_eq!(listeners.offer(rose_call("3100-201555", "W1AW-4")), Ok(()));
    assert_eq!((rung_as(&any), rung_as(&named)), (Some(id("W1AW-4")), None));
    let elsewhere = Called::Rose { address: x121("3100-201556"), ax25: Some(id("W1AW-4")) };
    assert!(listeners.answers_at(
        Kind::Rose,
        Called::Rose { address: x121("3100-201555"), ax25: Some(id("W1AW-4")) }
    ));
    assert!(!listeners.answers_at(Kind::Rose, elsewhere));
    assert_eq!(listeners.offer(rose_call("3100-201556", "W1AW-4")), Err(NotTaken::Refused));
}

#[test]
fn a_rose_call_to_no_callsign_goes_to_the_endpoint_naming_the_address_alone_and_no_other() {
    let listeners = Listeners::new();
    let named = rose_at("3100-201555", Some("NJ7P-3"));
    let (_named, named) = listeners.open(Kind::Rose, named, Ports::Every);
    let unnamed = || rose_call_to("3100-201555", None, &[]);
    assert_eq!(listeners.offer(unnamed()), Err(NotTaken::Refused));
    let (_any, any) = listeners.open(Kind::Rose, rose_at("3100-201555", None), Ports::Every);
    assert_eq!(listeners.offer(unnamed()), Ok(()));
    assert_eq!(rung(&[("any", &any), ("named", &named)]), ["any"]);
}

#[test]
fn a_rose_callsign_outranks_the_identifier_and_the_address_alone_takes_what_no_callsign_does() {
    let listeners = Listeners::new();
    let open = |callsign, takes| {
        let address = rose_at("3100-201555", callsign);
        listeners.open_taking(Kind::Rose, address, Ports::Every, takes).1
    };
    let named_cd = open(Some("NJ7P-3"), only(&[0xCD]));
    let any_cc = open(None, only(&[0xCC]));
    let any_rest = open(None, Takes::Rest);
    let endpoints = [("named 0xCD", &named_cd), ("any 0xCC", &any_cc), ("any rest", &any_rest)];
    for (callsign, user_data, expected) in [
        ("NJ7P-3", &[0xCD][..], "named 0xCD"),
        ("NJ7P-3", &[0xCC], "any 0xCC"),
        ("NJ7P-3", &[0xCE], "any rest"),
        ("NJ7P-3", &[], "any rest"),
        ("W1AW", &[0xCD], "any rest"),
    ] {
        assert_eq!(listeners.offer(rose_call_with("3100-201555", callsign, user_data)), Ok(()));
        assert_eq!(rung(&endpoints), [expected], "{callsign} {user_data:02X?}");
    }

    let named_rest = open(Some("NJ7P-3"), Takes::Rest);
    let endpoints = [
        ("named 0xCD", &named_cd),
        ("named rest", &named_rest),
        ("any 0xCC", &any_cc),
        ("any rest", &any_rest),
    ];
    for (callsign, user_data, expected) in [
        ("NJ7P-3", &[0xCD][..], "named 0xCD"),
        ("NJ7P-3", &[0xCC], "named rest"),
        ("NJ7P-3", &[], "named rest"),
        ("W1AW", &[0xCC], "any 0xCC"),
        ("W1AW", &[0xCD], "any rest"),
    ] {
        assert_eq!(listeners.offer(rose_call_with("3100-201555", callsign, user_data)), Ok(()));
        assert_eq!(rung(&endpoints), [expected], "{callsign} {user_data:02X?}");
    }
}

#[test]
fn a_rose_call_to_a_callsign_bound_but_not_listened_on_goes_to_no_endpoint_naming_the_address_alone()
 {
    let listeners = Listeners::new();
    let (_any, any) = listeners.open(Kind::Rose, rose_at("3100-201555", None), Ports::Every);
    let named = rose_at("3100-201555", Some("NJ7P-3"));
    listeners.bind(Kind::Rose, named, Ports::Every, Takes::Rest);
    assert_eq!(listeners.offer(rose_call("3100-201555", "NJ7P-3")), Err(NotTaken::Dropped));
    assert_eq!(rung_as(&any), None);
}

#[test]
fn a_name_is_answered_for_in_its_own_protocol_alone() {
    let listeners = Listeners::new();
    listeners.open(Kind::Netrom, Address::Station(id("NJ7P-2")), Ports::Every);
    assert!(listeners.answers_at(Kind::Netrom, Called::Station(id("NJ7P-2"))));
    assert!(!listeners.answers_at(Kind::Ax25, Called::Station(id("NJ7P-2"))));
}

#[test]
fn a_call_to_an_address_nobody_listens_on_yet_is_dropped_and_not_refused() {
    let listeners = Listeners::new();
    let (vhf, called) = (port::num(1), Called::Station(id("NJ7P")));
    let bound = listeners.bind(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, Takes::Rest);
    assert_eq!(listeners.answers(id("NJ7P"), vhf), Err(NotTaken::Dropped));
    assert_eq!(listeners.offer(call_to("NJ7P", vhf)), Err(NotTaken::Dropped));
    assert!(listeners.answers_at(Kind::Ax25, called));
    assert!(!listeners.listens_at(Kind::Ax25, called));

    let calls = listeners.listen(bound).expect("nobody listens on it yet");
    assert!(calls.try_take().is_none(), "what was dropped is gone");
    assert_eq!(listeners.offer(call_to("NJ7P", vhf)), Ok(()));
    assert!(calls.try_take().is_some());
    assert!(listeners.listens_at(Kind::Ax25, called));
    assert!(listeners.listen(bound).is_none(), "an address bound once is listened on once");
}

#[test]
fn of_several_bound_alike_the_one_listening_is_offered_a_call_and_then_the_oldest() {
    let listeners = Listeners::new();
    let vhf = port::num(1);
    let bind =
        || listeners.bind(Kind::Ax25, Address::Station(id("NJ7P")), Ports::Every, Takes::Rest);
    let (_first, second, third) = (bind(), bind(), bind());
    let newest = listeners.listen(third).expect("nobody listens on it yet");
    assert_eq!(listeners.offer(call_to("NJ7P", vhf)), Ok(()));
    assert!(newest.try_take().is_some());
    let older = listeners.listen(second).expect("nobody listens on it yet");
    assert_eq!(listeners.offer(call_to("NJ7P", vhf)), Ok(()));
    assert!(older.try_take().is_some() && newest.try_take().is_none());
}

#[test]
fn a_call_to_a_specific_address_nobody_listens_on_goes_to_no_other() {
    let listeners = Listeners::new();
    let vhf = port::num(1);
    let (_any, any) = listeners.open(Kind::Ax25, open("NJ7P"), Ports::Every);
    listeners.bind(Kind::Ax25, Address::Station(id("NJ7P-7")), Ports::Every, Takes::Rest);
    assert_eq!(listeners.offer(call_to("NJ7P-7", vhf)), Err(NotTaken::Dropped));
    assert_eq!(listeners.offer(call_to("NJ7P-8", vhf)), Ok(()));
    assert_eq!(any.try_take().map(|call| key_of(&call).local), Some(id("NJ7P-8")));
}
