// SPDX-License-Identifier: ISC

use std::path::Path;
use std::sync::Arc;

use super::*;
use tokio::net::UnixStream;
use urf::ax25;
use urf::circuit::{Close, Received};
use urf::dial::SocketPath;
use urf::packet::double::example::{
    ax25_caller, ax25_established, netrom_caller, netrom_established,
};
use urf::packet::double::{Double, Recorder, serve_at, serve_control, serve_descriptors};
use urf::service::passing::{Passed, pair};
use urf::session::{Established, Info};
use urf::station::testing::id;
use urf::telemetry::testing::{keep_warnings, warnings_about};
use urf::time::Clock;
use urf::transport::CircuitId;
use userd_client::sessions::Sessions;

mod userd_double;

const WITHIN: Duration = Duration::from_secs(20);
const UBBNODE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ubbnode");
const TERM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/term");
const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_760_000_000, 0);

struct Station {
    directory: tempfile::TempDir,
    config: urf_config::Config,
    router: Router,
    sessions: Sessions,
    mheard: crate::mheard::Handle,
    users: userd_client::Client,
}

async fn served(config: &chatd::config::Config) -> Chatd {
    let served = chatd::test_util::served(config, None, &Clock::fixed(NOW)).await;
    Chatd { conferences: served.client, passer: Passer::default() }
}

async fn station(kdl: &str, config_path: &Path) -> Station {
    let mut config = urf_config::testing::parse(kdl).unwrap();
    config.storage.dir = ":memory:".into();
    let directory = tempfile::tempdir().unwrap();
    config.storage.sockets = directory.path().to_owned();
    let mheard =
        crate::mheard::Handle::open_in(&config.storage.dir, config.heard().map(|heard| heard.keep))
            .unwrap();
    let users = userd::test_util::served().client;
    let destinations = Destinations::with_ttylink(&config, |config_of_ttylink| {
        ttylink::Port::new(
            config_of_ttylink,
            &config.station.id,
            config.bbs_id(),
            Clock::fixed(NOW),
        )
    })
    .unwrap();
    let chatd = match config.chatd_stanza() {
        Some(stanza) => {
            let stanza = urf::service::stanza("chatd", &stanza).unwrap();
            Some(served(&chatd::config::Config::parse(&stanza).unwrap()).await)
        }
        None => None,
    };
    let sessions = userd::test_util::sessions();
    let server = Server::new(
        config_path.to_owned(),
        sessions.clone(),
        stationd_session::station_socket::Directory::default(),
        Duration::from_secs(1),
    );
    let settings = Settings {
        ubbnode: UBBNODE.into(),
        term: TERM.into(),
        services: config.services.clone().unwrap_or_default(),
    };
    let router =
        Router::new(destinations, users.auth.clone(), mheard.clone(), server, settings, chatd);
    Station { directory, config, router, sessions, mheard, users }
}

const EVERY_SERVICE: &str = r#"
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
netrom { id "N7LEM-3"; }
services {
    node { address netrom "LEMNOD" }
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
        address tcp "127.0.0.1" 8011
        attach "pty"
    }
    spawn "TIP" {
        command "/usr/local/bin/tip"
        address ax25 "N7LEM-11"
        attach "pty" signals=#false
    }
    spawn "FBB" {
        command "/usr/local/bin/xfbbd" "-s"
        address ax25 "N7LEM-12"
        address tcp "127.0.0.1" 8012
        attach "socket"
    }
    spawn "DXC" {
        command "/usr/local/bin/dxc" "--radio"
        address ax25 "N7LEM-13"
        attach "tty"
    }
}
ttylink {
    address ax25 "N7LEM-10"
    operator { address tcp "127.0.0.1" 9030; callsign "N7LEM"; slots 1; }
}
"#;

fn served_by(serving: &Serving) -> String {
    match serving {
        Serving::Program(ubbnode) if ubbnode.path == Path::new(UBBNODE) => {
            assert_eq!(ubbnode.attach, Attach::Tty);
            let args: Vec<_> = ubbnode.args.iter().map(|arg| arg.to_str().unwrap()).collect();
            format!("ubbnode {} as {}", args.join(" "), ubbnode.service)
        }
        Serving::Program(program) => {
            let path =
                if program.path == Path::new(TERM) { Path::new("term") } else { &program.path };
            let args: Vec<_> = program.args.iter().map(|arg| arg.to_str().unwrap()).collect();
            let Program { service, attach, .. } = program;
            format!("{} {} as {service}, {attach:?}", path.display(), args.join(" "))
        }
        Serving::TtyLink(_) => "ttylink".to_owned(),
    }
}

async fn taken_by(router: &Router, arrival: &Arrival) -> String {
    match Refusal::of(arrival.caller.id, &router.auth).await {
        Some(Refusal::Barred(_)) => return "barred".to_owned(),
        Some(Refusal::Unchecked(_)) => return "unchecked".to_owned(),
        None => {}
    }
    match router.linked(arrival).await {
        Some(Conference::Chat) => "chat link".to_owned(),
        Some(Conference::Convers) => "convers link".to_owned(),
        None => served_by(&router.serving(arrival)),
    }
}

fn arrival(caller: &str, called: Address) -> Arrival {
    let caller = Caller {
        id: id(caller),
        protocol: Protocol::Ax25,
        authenticated: false,
        may_transmit: true,
        remote: None,
        port: None,
    };
    Arrival { caller, called }
}

async fn bar(users: &userd_client::Client, callsign: &str) {
    let operator = callsign.parse::<station::Callsign>().unwrap();
    users.auth.set_flags(&operator, userd_client::auth::Flags::DISABLED).await.unwrap();
}

#[tokio::test]
async fn who_serves_a_call_over_the_air_is_decided_by_who_calls_and_what_they_called() {
    let station = station(EVERY_SERVICE, Path::new("/nonexistent/station.kdl")).await;
    bar(&station.users, "G4KLX").await;
    for (caller, called, expected) in [
        ("KZ2X-7", "N7LEM", "ubbnode node as node"),
        ("KZ2X-7", "N7LEM-3", "ubbnode node as node"),
        ("KZ2X-7", "N7LEM-9", "ubbnode node as node"),
        ("KZ2X-7", "N7LEM-1", "ubbnode bbs as bbs"),
        ("KZ2X-7", "N7LEM-5", "ubbnode abtp as abtp"),
        ("KZ2X-7", "N7LEM-4", "ubbnode chat as chat"),
        ("KZ2X-7", "N7LEM-6", "ubbnode convers as convers"),
        ("KZ2X-7", "N7LEM-7", "ubbnode gateway DX as gateway"),
        ("KZ2X-7", "N7LEM-8", "term pty -- /usr/local/bin/wx --raw as WX, Pty { signals: true }"),
        (
            "KZ2X-7",
            "N7LEM-11",
            "term pty --no-signals -- /usr/local/bin/tip as TIP, Pty { signals: false }",
        ),
        ("KZ2X-7", "N7LEM-12", "term socket -- /usr/local/bin/xfbbd -s as FBB, Socket"),
        ("KZ2X-7", "N7LEM-13", "/usr/local/bin/dxc --radio as DXC, Tty"),
        ("KZ2X-7", "N7LEM-10", "ttylink"),
        ("VK2DOT", "N7LEM-4", "chat link"),
        ("VK2DOT", "N7LEM-6", "ubbnode convers as convers"),
        ("VK2DOT", "N7LEM", "ubbnode node as node"),
        ("VK2DOT-1", "N7LEM-6", "convers link"),
        ("VK2DOT-1", "N7LEM-4", "ubbnode chat as chat"),
        ("G4KLX-2", "N7LEM", "barred"),
        ("G4KLX", "N7LEM-8", "barred"),
    ] {
        let called = Address::Station(id(called));
        let arrival = arrival(caller, called);
        let taken = taken_by(&station.router, &arrival).await;
        assert_eq!(taken, expected, "{caller} called {}", arrival.called);
    }
}

struct OnTheAir {
    dir: tempfile::TempDir,
    packetd: Recorder,
    sessions: Sessions,
    mheard: crate::mheard::Handle,
    _directory: tempfile::TempDir,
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
    async fn new(kdl: &str, prepared: impl FnOnce(&mut Station)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("station.kdl"), kdl).unwrap();
        let mut station = station(kdl, &dir.path().join("station.kdl")).await;
        prepared(&mut station);
        let Station { directory, config, router, sessions, mheard, .. } = station;
        let (double, packetd) = Double::recording();
        packetd.neighbors_as(Vec::new());
        packetd.routes_as(urf::station::wire::Routes::default());
        packetd.circuits_as(Some(ax25_established()));
        packetd.netrom_circuits_as(Some(netrom_established()));
        let socket = |name| SocketPath::new(dir.path().join(name)).unwrap();
        let (control, descriptors) = (socket("control.sock"), socket("descriptors.sock"));
        serve_control(double.clone(), &control).await;
        serve_descriptors(double.clone(), &descriptors);
        let clients = serve_at(double).await;
        let listeners = urf_config::packetd::listeners(&config, &router.destinations);
        let _protocol = urf::packetd::Protocol::bring_up(
            urf::packetd::Sockets { control, clients, descriptors: Some(descriptors) },
            listeners.clone(),
            urf_config::packetd::identity(&config, &listeners),
            tokio::sync::broadcast::channel(4).0,
        );
        _protocol.listen(Arc::new(router));
        soon("the station listens", async || {
            packetd.steps().contains(&"start_ports").then_some(())
        })
        .await;
        Self { dir, packetd, sessions, mheard, _directory: directory, _protocol }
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

const NODE: &str = "station { id \"KZ2X-7\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }\nnetrom { id \"KZ2X-3\"; }\nservices { node { address netrom \"KZNODE\" }; }\n";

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
        (id("W1AW-5"), Protocol::Ax25, "node", &Some("vhf".parse::<urf::port::Name>().unwrap()))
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
    station.packetd.netrom_rings(0, netrom_caller());
    assert_eq!(station.started().await, "node G4KLX NET/ROM true true 1\n");
    let heard = station.mheard.all_entries().unwrap();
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

fn running(command: &str, attach: &str) -> String {
    format!(
        "station {{ id \"KZ2X\"; storage \"/var/lib/urf\"; sockets \"/run/urf\"; }}\nservices {{\n    spawn \"HI\" {{\n        \
         command {command}\n        address ax25 \"KZ2X-7\"\n        \
         address tcp \"127.0.0.1\" 8010\n        attach \"{attach}\"\n    }}\n}}\n"
    )
}

async fn is_handed_over(station: &OnTheAir, started: &str) {
    station.packetd.rings(0, ax25_caller());
    assert_eq!(station.started().await, started);
    assert_eq!((station.packetd.hands().len(), station.packetd.answers()), (1, vec![]));
    let listed = station.sessions.list().await.unwrap();
    let services: Vec<_> = listed.iter().map(|session| session.service.as_str()).collect();
    assert_eq!(services, ["HI"]);
}

#[tokio::test]
async fn a_call_for_a_program_that_knows_nothing_of_packetd_is_handed_to_term_unanswered() {
    let station = OnTheAir::new(&running("\"/usr/local/bin/hi\" \"73\"", "socket"), |_| {}).await;
    let started = "term socket -- /usr/local/bin/hi 73 W1AW-5 AX.25 true true 1\n";
    is_handed_over(&station, started).await;
}

#[tokio::test]
async fn a_call_for_a_program_that_controls_its_own_terminal_is_handed_to_the_program() {
    let station = OnTheAir::new(&running(&format!("\"{UBBNODE}\" \"73\""), "tty"), |_| {}).await;
    is_handed_over(&station, "73 W1AW-5 AX.25 true true 1\n").await;
}

#[tokio::test]
async fn a_barred_caller_is_answered_told_so_and_disconnected() {
    let users = userd::test_util::served().client;
    bar(&users, "W1AW").await;
    let station = OnTheAir::new(NODE, |station| station.router.auth = users.auth).await;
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
async fn a_call_is_served_while_userd_has_yet_to_answer_about_another_caller() {
    let mut userd = userd_double::Userd::withholding("W1AW");
    let auth = userd.client.auth.clone();
    let station = OnTheAir::new(NODE, |station| station.router.auth = auth).await;
    station.packetd.rings(0, ax25_caller());
    let asked = tokio::time::timeout(WITHIN, userd.next_asked()).await;
    assert_eq!(asked.expect("userd is asked about W1AW"), "W1AW");

    station.packetd.rings(0, ax25::wire::Caller { remote: id("VK2DOT"), ..ax25_caller() });
    let asked = tokio::time::timeout(WITHIN, userd.next_asked()).await;
    assert_eq!(asked.expect("userd is asked about VK2DOT"), "VK2DOT");
    assert_eq!(station.packetd.answers(), []);

    userd.answers();
    let callers = soon("both are served", async || {
        let listed = station.sessions.list().await.unwrap();
        let mut callers: Vec<_> = listed.iter().map(|session| session.caller).collect();
        callers.sort();
        (callers.len() == 2).then_some(callers)
    })
    .await;
    assert_eq!(callers, [id("VK2DOT"), id("W1AW-5")]);
}

#[tokio::test]
async fn userd_is_asked_once_about_a_caller() {
    let mut userd = userd_double::Userd::withholding("W1AW");
    userd.answers();
    let auth = userd.client.auth.clone();
    let station = OnTheAir::new(NODE, |station| station.router.auth = auth).await;
    station.packetd.rings(0, ax25_caller());
    assert_eq!(station.started().await, "node W1AW-5 AX.25 true true 1\n");
    assert_eq!(userd.asked_since(), ["W1AW"]);
}

struct Rung {
    info: Info,
    circuit: Circuit,
}

#[async_trait::async_trait]
impl Ringing for Rung {
    fn info(&self) -> &Info {
        &self.info
    }

    async fn answer(self: Box<Self>) -> Result<Established, urf::packetd::NotConnected> {
        let protocol = self.info.protocol;
        let port = self.info.port().cloned();
        Ok(Established { id: CircuitId(1), protocol, port, circuit: self.circuit })
    }

    async fn hand(self: Box<Self>) -> Result<std::os::fd::OwnedFd, urf::packet::Error> {
        Err(urf::packet::Gone::Ended.into())
    }
}

fn ringing(caller: &str, called: &str) -> (Circuit, Box<Rung>) {
    let (ours, circuit) = urf::circuit::pair(4);
    let info = Info {
        remote: Address::Station(id(caller)),
        local: Address::Station(id(called)),
        user: None,
        protocol: Protocol::Ax25,
        link: urf::session::Link {
            port: "vhf".parse::<urf::port::Name>().unwrap(),
            local: id(called),
            remote: id(caller),
        },
    };
    (ours, Box::new(Rung { info, circuit }))
}

async fn told(circuit: &mut Circuit) -> String {
    let mut heard = Vec::new();
    loop {
        match circuit.recv().await {
            Received::Data(data) => heard.extend_from_slice(&data),
            Received::Closed(close) => {
                assert_eq!(close, Close::normal());
                return String::from_utf8(heard).unwrap();
            }
            other => panic!("{other:?} after {heard:?}"),
        }
    }
}

const UNCHECKED: &str = "The station cannot check who you are right now. Call again later.\r";

#[tokio::test(start_paused = true)]
async fn a_caller_is_told_to_call_again_when_userd_does_not_answer_within_five_seconds() {
    use urf::session::Router as _;

    keep_warnings();
    let userd = userd_double::Userd::withholding("G4KLX");
    let mut station = station(NODE, Path::new("/nonexistent/station.kdl")).await;
    station.router.auth = userd.client.auth.clone();
    let (mut circuit, call) = ringing("G4KLX-7", "KZ2X-7");
    let rang = tokio::time::Instant::now();
    let routed = tokio::time::timeout(WITHIN, station.router.route(call)).await;
    assert_eq!((routed, rang.elapsed()), (Ok(()), Duration::from_secs(5)));
    assert_eq!(told(&mut circuit).await, UNCHECKED);
    assert_eq!(
        warnings_about("G4KLX-7"),
        ["G4KLX-7 cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test]
async fn a_caller_is_told_to_call_again_when_userd_is_not_there() {
    use urf::session::Router as _;

    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(theirs);
    let mut station = station(NODE, Path::new("/nonexistent/station.kdl")).await;
    station.router.auth = userd_client::Client::over(ours).unwrap().auth;
    let (mut circuit, call) = ringing("G4KLX-8", "KZ2X-7");
    station.router.route(call).await;
    assert_eq!(told(&mut circuit).await, UNCHECKED);
}

#[tokio::test]
async fn a_rose_caller_that_gives_no_ax25_address_gets_no_session() {
    use urf::session::Router as _;

    keep_warnings();
    let station = station(NODE, Path::new("/nonexistent/station.kdl")).await;
    let (mut circuit, mut call) = ringing("W1AW", "KZ2X-7");
    call.info.protocol = Protocol::Rose;
    call.info.remote = Address::X121("2403110200".parse::<urf::rose::Address>().unwrap());
    station.router.route(call).await;
    assert_eq!(told(&mut circuit).await, "");
    assert_eq!(
        warnings_about("2403110200"),
        ["2403110200 called KZ2X-7: no AX.25 address to run a session for"]
    );
}

const LINKED: &str = r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    chat {
        address ax25 "KZ2X-7"
        link { remote "W1AW-5" }
    }
}
"#;
const UNLINKED: &str = r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    chat {
        address ax25 "KZ2X-7"
        link { remote "VK2DOT" }
    }
}
"#;
const CONVERS_LINKED: &str = r#"
station { id "KZ2X"; storage "/var/lib/urf"; sockets "/run/urf" }
services {
    convers {
        address ax25 "KZ2X-7"
        link "W1AW-5"
    }
}
"#;

fn connected(station: &mut Station) -> Passed {
    let (passer, taken) = pair().unwrap();
    station.router.chatd.as_mut().unwrap().passer = Passer::from(passer);
    Passed::over(taken).unwrap()
}

#[tokio::test]
async fn a_link_partners_call_is_handed_over_unanswered_and_passed_to_chatd() {
    for (kdl, number) in [(LINKED, 1), (CONVERS_LINKED, 2)] {
        let mut passed = None;
        let station = OnTheAir::new(kdl, |station| passed = Some(connected(station))).await;
        station.packetd.rings(0, ax25_caller());
        let next = passed.as_mut().unwrap().next();
        let record = tokio::time::timeout(WITHIN, next).await.expect("passed in time").unwrap();
        assert_eq!(record.number, number);
        assert_eq!((station.packetd.hands().len(), station.packetd.answers()), (1, vec![]));
        assert_eq!(station.sessions.list().await.unwrap(), []);
        assert!(!station.has_started());

        station.packetd.identity_as(urf::packet::double::example::node_identity());
        let monitor = tokio::sync::broadcast::channel(4).0;
        let call = urf::packetd::handed::Call::answer(record.connection, monitor).await.unwrap();
        assert_eq!(call.info.caller(), Some(id("W1AW-5")));
        assert_eq!(station.packetd.answers().len(), 1);
    }
}

#[tokio::test]
async fn a_caller_that_is_no_link_partner_goes_to_ubbnode_from_the_same_address() {
    let station = OnTheAir::new(UNLINKED, |_| {}).await;
    station.packetd.rings(0, ax25_caller());
    assert_eq!(station.started().await, "chat W1AW-5 AX.25 true true 1\n");
    assert_eq!((station.packetd.hands().len(), station.packetd.answers()), (1, vec![]));
}

#[tokio::test]
async fn a_station_only_chatd_knows_for_a_chat_node_is_passed_to_it() {
    let mut passed = None;
    let elsewhere = tempfile::tempdir().unwrap();
    let knows = "chat {\n    link {\n        remote \"W1AW-5\"\n    }\n}\n";
    let chatd = served(&chatd::test_util::config(elsewhere.path(), knows)).await;
    let station = OnTheAir::new(UNLINKED, |station| {
        station.router.chatd = Some(chatd);
        passed = Some(connected(station));
    })
    .await;
    station.packetd.rings(0, ax25_caller());
    let next = passed.as_mut().unwrap().next();
    let record = tokio::time::timeout(WITHIN, next).await.expect("passed in time").unwrap();
    assert_eq!(record.number, 1);
    assert!(!station.has_started());
}

struct Unanswering {
    _passed: Passed,
    _requests: UnixStream,
}

fn unanswering(station: &mut Station) -> Unanswering {
    let _passed = connected(station);
    let (ours, _requests) = UnixStream::pair().unwrap();
    let chatd = station.router.chatd.as_mut().unwrap();
    chatd.conferences = Conferences::over(urf::dial::over(ours));
    Unanswering { _passed, _requests }
}

#[tokio::test(start_paused = true)]
async fn a_caller_is_taken_for_a_person_when_chatd_does_not_answer_within_250_ms() {
    keep_warnings();
    let mut station = station(UNLINKED, Path::new("/nonexistent/station.kdl")).await;
    let _chatd = unanswering(&mut station);
    let asked = tokio::time::Instant::now();
    let is_node = tokio::time::timeout(WITHIN, station.router.is_chat_node(&id("G4KLX-9"))).await;
    assert_eq!((is_node, asked.elapsed()), (Ok(false), Duration::from_millis(250)));
    assert_eq!(
        warnings_about("G4KLX-9"),
        ["G4KLX-9 is taken for a user and not for a chat node: chatd did not answer within 250ms"]
    );
}

#[tokio::test]
async fn a_caller_goes_to_ubbnode_from_the_chat_address_when_chatd_does_not_answer() {
    let mut chatd = None;
    let station = OnTheAir::new(UNLINKED, |station| chatd = Some(unanswering(station))).await;
    station.packetd.rings(0, ax25_caller());
    assert_eq!(station.started().await, "chat W1AW-5 AX.25 true true 1\n");
    assert_eq!((station.packetd.hands().len(), station.packetd.answers()), (1, vec![]));
    drop(chatd);
}

#[tokio::test]
async fn a_link_partners_call_is_rejected_while_chatd_is_not_running() {
    let station = OnTheAir::new(LINKED, |_| {}).await;
    station.packetd.rings(0, ax25_caller());
    soon("the call is rejected", async || (station.packetd.rejects().len() == 1).then_some(()))
        .await;
    assert_eq!((station.packetd.hands(), station.packetd.answers()), (vec![], vec![]));
    assert!(!station.has_started());
}
