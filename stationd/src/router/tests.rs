// SPDX-License-Identifier: ISC

use std::path::Path;

use tokio_util::sync::CancellationToken;

use super::*;
use crate::session::{Conferencing, call};
use urf::config::services::Name;
use urf::dial::SocketPath;
use urf::packet::double::example::{
    ax25_caller, ax25_established, netrom_caller, netrom_established,
};
use urf::packet::double::{Double, Recorder, serve_at, serve_control, serve_descriptors};
use urf::types::station::testing::id;
use urf::types::time::Clock;
use userd_client::sessions::Sessions;

const WITHIN: Duration = Duration::from_secs(20);
const UBBNODE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ubbnode");
const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);

struct Station {
    config: urf::config::Config,
    router: Router,
    sessions: Sessions,
    stores: urf::store::Stores,
    identities: urf::identity::store::Handle,
}

fn station(kdl: &str, config_path: &Path) -> Station {
    let mut config = urf::config::parse_kdl_station_config(kdl).unwrap().into_config();
    config.storage.sqlite_data_dir = ":memory:".into();
    let stores = urf::store::open_stores(&config).unwrap();
    let identities = urf::identity::store::Handle::in_memory();
    let auth = urf::auth::AuthService::new(
        urf::auth::Config::from(&config),
        urf::identity::Local::new(identities.clone()),
    );
    let destinations = Destinations::with_ttylink(&config, |ttylink| {
        crate::ttylink::Port::new(ttylink, &config.station.id, config.bbs_id(), Clock::fixed(NOW))
    })
    .unwrap();
    let publisher = chatd::hub::Publisher::bind("tcp://127.0.0.1:*").unwrap();
    let components = crate::components(&config, None, &publisher, &CancellationToken::new());
    let sessions = userd::test_util::sessions();
    let manager = Manager::new(
        config_path.to_owned(),
        sessions.clone(),
        stationd::lookup::Directory::default(),
        call::Calls::new(None, std::collections::BTreeSet::new()),
        Conferencing::default(),
        None,
        Duration::from_secs(1),
    );
    let settings = Settings {
        ubbnode: UBBNODE.into(),
        transmit: config.services.clone().unwrap_or_default(),
        max_data_wait: Duration::ZERO,
    };
    let messagesd = messagesd::test_util::served_at(config.bbs_id()).client;
    let router =
        Router::new(destinations, auth, stores.clone(), messagesd, manager, settings, components);
    Station { config, router, sessions, stores, identities }
}

const EVERY_SERVICE: &str = r#"
station { id "N7LEM" }
netrom { id "N7LEM-3"; alias "LEMNOD"; }
services {
    bbs {
        address ax25 "N7LEM-1"
        abtp { address ax25 "N7LEM-5" }
    }
    chat {
        address ax25 "N7LEM-4"
        address tcp "127.0.0.1" 8010
        link { remote "VK2DOT" }
    }
    convers {
        address ax25 "N7LEM-6"
        link "VK2DOT-1"
    }
    gateway "DX" {
        call netrom "DOTNOD"
        address ax25 "N7LEM-7"
    }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-8"
        attach "pty"
    }
}
ttylink {
    address ax25 "N7LEM-10"
    operator { address tcp "127.0.0.1" 9030; callsign "N7LEM"; slots 1; }
}
"#;

fn served_by(serving: &Serving) -> String {
    let program = |program: &Program| {
        let args = program.args.iter().map(|arg| arg.to_str().unwrap()).collect::<Vec<_>>();
        format!("{} {}, {}", program.path.display(), args.join(" "), program.service)
    };
    match serving {
        Serving::Ubbnode { program: ubbnode, mode } => {
            assert_eq!(ubbnode.path, Path::new(UBBNODE));
            assert_eq!(ubbnode.attach, Attach::Tty);
            let args: Vec<_> = ubbnode.args.iter().map(|arg| arg.to_str().unwrap()).collect();
            format!("ubbnode {} as {}, {mode:?}", args.join(" "), ubbnode.service)
        }
        Serving::Stationd(answerer) => match answerer {
            Answerer::Barred => "barred".to_owned(),
            Answerer::Sftp => "sftp".to_owned(),
            Answerer::Operator(_) => "ttylink operator".to_owned(),
            Answerer::Chat(_) => "chat link".to_owned(),
            Answerer::Convers(_) => "convers link".to_owned(),
            Answerer::TtyLink(_) => "ttylink".to_owned(),
            Answerer::Program(spawned) => {
                format!("{}, {:?}", program(spawned), spawned.attach)
            }
        },
    }
}

fn arrival(caller: &str, origin: Origin, wanted: Wanted, called: Address) -> Arrival {
    let caller = Caller {
        id: id(caller),
        protocol: Protocol::Ax25,
        authenticated: false,
        may_transmit: true,
        remote: None,
        port: None,
    };
    Arrival { caller, origin, wanted, called, service: None }
}

fn bar(station: &Station, callsign: &str) {
    let operator = station::Callsign::new(callsign).unwrap();
    let disable = |record: &mut urf::identity::store::Record| {
        record.flags = urf::identity::Flags::DISABLED;
    };
    station.identities.update(&operator, disable).unwrap();
}

#[tokio::test]
async fn who_serves_a_call_over_the_air_is_decided_by_who_calls_and_what_they_called() {
    let station = station(EVERY_SERVICE, Path::new("/nonexistent/station.kdl"));
    bar(&station, "G4KLX");
    for (caller, called, expected) in [
        ("KZ2X-7", "N7LEM", "ubbnode node as node, Cooked"),
        ("KZ2X-7", "N7LEM-3", "ubbnode node as node, Cooked"),
        ("KZ2X-7", "N7LEM-9", "ubbnode node as node, Cooked"),
        ("KZ2X-7", "N7LEM-1", "ubbnode bbs as bbs, Cooked"),
        ("KZ2X-7", "N7LEM-5", "ubbnode abtp as abtp, Raw"),
        ("KZ2X-7", "N7LEM-4", "ubbnode chat as chat, Cooked"),
        ("KZ2X-7", "N7LEM-6", "ubbnode convers as convers, Cooked"),
        ("KZ2X-7", "N7LEM-7", "ubbnode gateway DX as gateway, Cooked"),
        ("KZ2X-7", "N7LEM-8", "/usr/local/bin/wx --raw, WX, Pty { signals: true }"),
        ("KZ2X-7", "N7LEM-10", "ttylink"),
        ("VK2DOT", "N7LEM-4", "chat link"),
        ("VK2DOT", "N7LEM-6", "ubbnode convers as convers, Cooked"),
        ("VK2DOT", "N7LEM", "ubbnode node as node, Cooked"),
        ("VK2DOT-1", "N7LEM-6", "convers link"),
        ("VK2DOT-1", "N7LEM-4", "ubbnode chat as chat, Cooked"),
        ("G4KLX-2", "N7LEM", "barred"),
        ("G4KLX", "N7LEM-8", "barred"),
    ] {
        let called = Address::Station(id(called));
        let arrival = arrival(caller, Origin::Radio, Wanted::Session, called);
        let serving = station.router.serving(&arrival).await;
        assert_eq!(served_by(&serving), expected, "{caller} called {}", arrival.called);
    }
}

#[tokio::test]
async fn a_caller_from_the_internet_is_never_taken_for_a_link() {
    let station = station(EVERY_SERVICE, Path::new("/nonexistent/station.kdl"));
    bar(&station, "G4KLX");
    let operator = station.router.destinations.ttylink().unwrap().clone();
    for (caller, wanted, service, expected) in [
        ("VK2DOT", Wanted::Session, "chat", "ubbnode chat as chat, Cooked"),
        ("KZ2X", Wanted::Session, "telnet", "ubbnode node as node, Cooked"),
        ("KZ2X", Wanted::Sftp, "ssh", "sftp"),
        ("N7LEM", Wanted::Operator(operator), "ttylink", "ttylink operator"),
        ("G4KLX", Wanted::Session, "telnet", "barred"),
        ("G4KLX", Wanted::Sftp, "ssh", "barred"),
    ] {
        let called = Address::Socket("127.0.0.1:8010".parse().unwrap());
        let arrival = Arrival {
            service: Some(Name::given(service)),
            ..arrival(caller, Origin::Ssh, wanted, called)
        };
        let serving = station.router.serving(&arrival).await;
        assert_eq!(served_by(&serving), expected, "{caller} at {service}");
    }
}

struct OnTheAir {
    dir: tempfile::TempDir,
    packetd: Recorder,
    sessions: Sessions,
    stores: urf::store::Stores,
    _protocol: urf::packetd::Protocol,
}

async fn soon<T>(what: &str, mut ready: impl AsyncFnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        if let Some(ready) = ready().await {
            return ready;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

impl OnTheAir {
    async fn new(kdl: &str, prepared: impl FnOnce(&Station)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("station.kdl"), kdl).unwrap();
        let station = station(kdl, &dir.path().join("station.kdl"));
        prepared(&station);
        let Station { config, router, sessions, stores, .. } = station;
        let (double, packetd) = Double::recording();
        packetd.neighbors_as(Vec::new());
        packetd.routes_as(urf::wire::station::Routes::default());
        packetd.circuits_as(Some(ax25_established()));
        packetd.netrom_circuits_as(Some(netrom_established()));
        let socket = |name| SocketPath::new(dir.path().join(name)).unwrap();
        let (control, descriptors) = (socket("control.sock"), socket("descriptors.sock"));
        serve_control(double.clone(), &control).await;
        serve_descriptors(double.clone(), &descriptors);
        let clients = serve_at(double).await;
        let listeners = urf::packetd::Listeners::new(
            &config.station.id,
            config.netrom.as_ref().map(|netrom| &netrom.id),
            &router.destinations,
        );
        let _protocol = urf::packetd::Protocol::bring_up(
            urf::packetd::Sockets { control, clients, descriptors: Some(descriptors) },
            listeners.clone(),
            urf::packetd::identity(&config, &listeners),
            tokio::sync::broadcast::channel(4).0,
        );
        _protocol.listen(Arc::new(router));
        soon("the station listens", async || {
            packetd.steps().contains(&"start_ports").then_some(())
        })
        .await;
        Self { dir, packetd, sessions, stores, _protocol }
    }

    async fn started(&self) -> String {
        let started = self.dir.path().join("station.kdl.started");
        soon("ubbnode starts", async || std::fs::read_to_string(&started).ok()).await
    }

    fn has_started(&self) -> bool {
        self.dir.path().join("station.kdl.started").exists()
    }

    async fn is_sent(&self, expected: &str) {
        soon(expected, async || {
            let sent = self.packetd.written(0).concat();
            (sent.len() >= expected.len()).then(|| assert_eq!(sent, expected.as_bytes()))
        })
        .await;
    }
}

const NODE: &str = "station { id \"KZ2X-7\" }\nnetrom { id \"KZ2X-3\"; alias \"KZNODE\"; }\n";

#[tokio::test]
async fn a_call_for_ubbnode_is_handed_to_it_unanswered_and_listed_until_it_exits() {
    let station = OnTheAir::new(NODE, |_| {}).await;
    station.packetd.rings(0, ax25_caller());
    assert_eq!(station.started().await, "node W1AW-5 AX.25 true true 1\n");
    assert_eq!(station.packetd.hands().len(), 1);
    assert_eq!(station.packetd.answers(), []);
    let listed = soon("its pid is listed", async || {
        let listed = station.sessions.list().await.unwrap();
        listed.first().is_some_and(|session| session.pid.is_some()).then_some(listed)
    })
    .await;
    let session = &listed[0];
    assert_eq!(
        (session.caller, session.protocol, session.service.as_str(), &session.port),
        (
            id("W1AW-5"),
            Protocol::Ax25,
            "node",
            &Some(urf::types::port::Name::parse("vhf").unwrap())
        )
    );
    assert_eq!(session.remote, Some(Address::Station(id("W1AW-5"))));

    std::fs::remove_file(station.dir.path().join("station.kdl")).unwrap();
    soon("the session is gone", async || {
        station.sessions.list().await.unwrap().is_empty().then_some(())
    })
    .await;
    assert_eq!(station.packetd.answers(), []);
}

#[tokio::test]
async fn a_netrom_caller_is_recorded_as_heard_and_handed_over_as_its_user() {
    let station = OnTheAir::new(NODE, |_| {}).await;
    station.packetd.netrom_rings(1, netrom_caller());
    assert_eq!(station.started().await, "node G4KLX NET/ROM true true 1\n");
    let heard = station.stores.mheard.all_entries().unwrap();
    assert_eq!(heard.iter().map(|heard| heard.id).collect::<Vec<_>>(), [id("G4KLX")]);
    assert_eq!((station.packetd.hands().len(), station.packetd.answers()), (1, vec![]));
}

#[tokio::test]
async fn a_call_that_packetd_does_not_hand_over_is_rejected_and_starts_nothing() {
    let station = OnTheAir::new(NODE, |_| {}).await;
    station.packetd.refuse_hands(Some(packet_api::v1::ErrorReason::NoRoom));
    station.packetd.rings(0, ax25_caller());
    soon("the call is rejected", async || (station.packetd.rejects().len() == 1).then_some(()))
        .await;
    assert_eq!(station.packetd.answers(), []);
    assert_eq!(station.sessions.list().await.unwrap(), []);
    assert!(!station.has_started());
}

#[tokio::test]
async fn a_call_for_another_program_is_answered_and_relayed() {
    let kdl = r#"
station { id "KZ2X" }
services {
    spawn "HI" {
        command "/bin/sh" "-c" "echo hello; read line"
        address ax25 "KZ2X-7"
        attach "socket"
    }
}
"#;
    let station = OnTheAir::new(kdl, |_| {}).await;
    station.packetd.rings(0, ax25_caller());
    station.is_sent("hello\n").await;
    assert_eq!((station.packetd.hands(), station.packetd.answers().len()), (vec![], 1));
}

#[tokio::test]
async fn a_barred_caller_is_answered_told_so_and_disconnected() {
    let station = OnTheAir::new(NODE, |station| bar(station, "W1AW")).await;
    station.packetd.rings(0, ax25_caller());
    station.is_sent("W1AW-5 is not allowed here.\r").await;
    soon("the circuit is disconnected", async || {
        (station.packetd.disconnects(0) == 1).then_some(())
    })
    .await;
    assert_eq!(station.packetd.hands(), []);
    assert_eq!(station.sessions.list().await.unwrap(), []);
    assert!(!station.has_started());
}

#[tokio::test]
async fn a_chat_link_partner_is_answered_by_the_chat_component() {
    let kdl = r#"
station { id "KZ2X" }
services {
    chat {
        address ax25 "KZ2X-7"
        link { remote "W1AW-5" }
    }
}
"#;
    let station = OnTheAir::new(kdl, |_| {}).await;
    station.packetd.rings(0, ax25_caller());
    soon("the call is answered", async || (station.packetd.answers().len() == 1).then_some(()))
        .await;
    assert_eq!(station.packetd.hands(), []);
    assert!(!station.has_started());
}
