// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::sync::OnceLock;

use tokio_util::sync::CancellationToken;
use urf::auth::{AuthService, Config};
use urf::identity::{Local, store};

use super::{Connection, Listener, Service, Waiting};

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
        address: SocketAddr::from(([127, 0, 0, 1], port)),
        sender,
        offers,
        stop: CancellationToken::new(),
        calls: CancellationToken::new(),
    }
}

fn waiting(owner: u64) -> Waiting {
    let (circuit, _caller) = urf::circuit::pair(1);
    Waiting { owner: Connection::from(owner), circuit }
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
fn two_sessions_offered_at_once_are_numbered_apart() {
    loom::model(|| {
        let service = service();
        let other = {
            let service = service.clone();
            loom::thread::spawn(move || service.wait(waiting(2)))
        };
        let mine = service.wait(waiting(1));
        let theirs = other.join().expect("the other thread");
        assert_ne!(mine, theirs);
        let sessions = service.sessions();
        assert_eq!(sessions.get(&mine).map(|w| w.owner), Some(Connection::from(1)));
        assert_eq!(sessions.get(&theirs).map(|w| w.owner), Some(Connection::from(2)));
    });
}

#[test]
fn a_session_attached_while_another_is_offered_leaves_the_new_one_waiting() {
    loom::model(|| {
        let service = service();
        let attached = service.wait(waiting(1));
        let attaching = {
            let service = service.clone();
            loom::thread::spawn(move || service.sessions().remove(&attached).is_some())
        };
        let offered = service.wait(waiting(1));
        assert!(attaching.join().expect("the attaching thread"));
        let left: Vec<u64> = service.sessions().keys().copied().collect();
        assert_eq!(left, [offered]);
    });
}
