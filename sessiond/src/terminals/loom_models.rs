// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::sync::OnceLock;

use tokio_util::sync::CancellationToken;
use urf::auth::{AuthService, Config};
use urf::identity::{Local, store};
use urf::transport::Protocol;
use urf::types::station;

use super::{Connection, Listener, Live, Service};

fn service() -> Service {
    static AUTH: OnceLock<AuthService> = OnceLock::new();
    let auth = AUTH.get_or_init(|| {
        AuthService::new(Config::for_tests(), Local::new(store::Handle::in_memory()))
    });
    Service::new(auth.clone())
}

fn listener(owner: u64, port: u16) -> Listener {
    let (sender, offers) = async_channel::bounded(1);
    Listener {
        owner: Connection::from(owner),
        protocol: Protocol::Telnet,
        address: SocketAddr::from(([127, 0, 0, 1], port)),
        backlog: 1,
        sender,
        offers,
        stop: CancellationToken::new(),
    }
}

fn live(user: &str) -> Live {
    Live {
        protocol: Protocol::Telnet,
        remote: SocketAddr::from(([127, 0, 0, 1], 40000)),
        local: SocketAddr::from(([127, 0, 0, 1], 6300)),
        user: station::Id::parse(user).expect("a station"),
        opened: jiff::Timestamp::UNIX_EPOCH,
    }
}

#[test]
fn a_lost_connection_takes_its_own_listeners_and_no_others() {
    loom::model(|| {
        let service = service();
        let lost = service.register(listener(1, 6300));
        let listening = {
            let service = service.clone();
            loom::thread::spawn(move || service.register(listener(2, 6301)))
        };
        service.connection_lost(Connection::from(1));
        let kept = listening.join().expect("the listening thread");
        assert_ne!(lost, kept);
        let owners: Vec<(u64, Connection)> =
            service.listeners().iter().map(|(id, l)| (*id, l.owner)).collect();
        assert_eq!(owners, [(kept, Connection::from(2))]);
    });
}

#[test]
fn two_circuits_taken_at_once_are_numbered_apart() {
    loom::model(|| {
        let service = service();
        let other = {
            let service = service.clone();
            loom::thread::spawn(move || service.admit(live("N7LEM")))
        };
        let mine = service.admit(live("VK2DOT"));
        let theirs = other.join().expect("the other thread");
        assert_ne!(mine, theirs);
        let circuits = service.circuits();
        assert_eq!(circuits.get(&mine).map(|l| l.user.to_string()), Some("VK2DOT".to_owned()));
        assert_eq!(circuits.get(&theirs).map(|l| l.user.to_string()), Some("N7LEM".to_owned()));
    });
}

#[test]
fn a_circuit_ending_while_another_is_taken_leaves_the_new_one() {
    loom::model(|| {
        let service = service();
        let ending = service.admit(live("N7LEM"));
        let hanging_up = {
            let service = service.clone();
            loom::thread::spawn(move || service.circuits().remove(&ending).is_some())
        };
        let taken = service.admit(live("VK2DOT"));
        assert!(hanging_up.join().expect("the hanging-up thread"));
        let left: Vec<u64> = service.circuits().keys().copied().collect();
        assert_eq!(left, [taken]);
    });
}
