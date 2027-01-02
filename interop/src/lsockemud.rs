// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::env::VarError;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Output, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

use bytes::Bytes;
use rax25_testkit::program;
use rustix::process::{Pid, Signal, WaitOptions};
use testkit::packetd::{Bins, Ether, Netrom, Packetd, Station};
use testkit::process::{ChildGuard, env_path, spawn_command, spawn_with};
use testkit::wait::{polled, tried_async};
use testkit::{LogDir, log_dir, socket_at, write_file};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use urf::dial;
use urf::monitor::wire::{Ax25Filter, Direction, Event, Watch, Watched};
use urf::monitor::{self, Frame};
use urf::netrom::Alias;
use urf::netrom::routing::Quality;
use urf::packet::calls::{Ax25, Bind, Cause, Netrom as NetromCalls, Rose as RoseCalls};
use urf::packet::wire::Settings;
use urf::packet::{
    Arrival, Calls, Circuit, Closed, Control, Endpoint, Handle, Monitor, NotConnected, Received,
};
use urf::rose::codec::packet::{Packet, PacketBody};
use urf::service::testing::Stationd;
use urf::station;
use urf::station::wire::{Neighbor, NeighborOptions, RouteAdd};
use urf::{ax25, netrom, port, rose};

const INTERFACES: &str = r#"interface "ax0" { ax25 { port "vhf"; id "KZ2X-1"; }; }
interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }
interface "ax1" { ax25 { port "hf"; id "KZ2X-3"; }; }
interface "ax2" { ax25 { port "uhf"; id "KZ2X-5"; }; }
"#;

pub const AXPORTS: &str = "vhf KZ2X-1 1200 255 2 VHF\n\
                           hf KZ2X-3 300 128 1 HF\n\
                           uhf KZ2X-5 9600 255 7 UHF\n";

pub const NRPORTS: &str = "netrom KZ2X-2 KZNODE 236 NET/ROM\n";

const ROSE_INTERFACE: &str = r#"interface "rose0" { rose { address "3100123456"; }; }
"#;

pub const RSPORTS: &str = "rose 3100123456 ROSE\n";

pub const NEAR_X121: &str = "3100123456";
pub const FAR_X121: &str = "3100765432";
pub const ROSE_USER: &str = "KZ2X-7";

struct Timers {
    link: &'static str,
    netrom: &'static str,
    rose: &'static str,
}

const DEFAULTS: Timers = Timers { link: "", netrom: "", rose: "" };

const PAST_THE_ALARM: Timers =
    Timers { link: "t1 \"3s\"\nn2 30", netrom: "n2 10", rose: "t1 \"200s\"" };

#[derive(Clone, Copy)]
enum BuiltWith {
    Libax25,
    Librax25,
}

impl BuiltWith {
    fn this_run() -> Self {
        static THIS_RUN: LazyLock<BuiltWith> = LazyLock::new(BuiltWith::from_env);
        *THIS_RUN
    }

    fn from_env() -> Self {
        match std::env::var("PROGRAMS_BUILT_WITH").as_deref() {
            Ok("libax25") | Err(VarError::NotPresent) => Self::Libax25,
            Ok("librax25") => Self::Librax25,
            other => panic!("PROGRAMS_BUILT_WITH is {other:?}, not libax25 or librax25"),
        }
    }
}

pub fn ax25_apps() -> PathBuf {
    env_path(match BuiltWith::this_run() {
        BuiltWith::Libax25 => "AX25APPS_PREFIX",
        BuiltWith::Librax25 => "AX25APPS_LIBRAX25_PREFIX",
    })
}

pub fn ax25_tools() -> PathBuf {
    env_path(match BuiltWith::this_run() {
        BuiltWith::Libax25 => "AX25TOOLS_PREFIX",
        BuiltWith::Librax25 => "AX25TOOLS_LIBRAX25_PREFIX",
    })
}

pub fn fpac() -> PathBuf {
    env_path(match BuiltWith::this_run() {
        BuiltWith::Libax25 => "FPAC_PREFIX",
        BuiltWith::Librax25 => "FPAC_LIBRAX25_PREFIX",
    })
}

pub fn fpac_configuration(near: &Lsockemud) -> PathBuf {
    let prefix = match BuiltWith::this_run() {
        BuiltWith::Libax25 => near.libax25.clone(),
        BuiltWith::Librax25 => fpac(),
    };
    prefix.join("etc/ax25")
}

pub fn preload() -> Option<PathBuf> {
    match BuiltWith::this_run() {
        BuiltWith::Libax25 => Some(librax25().join("librax25.so")),
        BuiltWith::Librax25 => None,
    }
}

pub fn preload_variable() -> Option<(&'static str, PathBuf)> {
    preload().map(|librax25| ("LD_PRELOAD", librax25))
}

pub fn preload_variable_with(library: &Path) -> (&'static str, String) {
    let libraries = match preload() {
        Some(librax25) => format!("{} {}", librax25.display(), library.display()),
        None => library.display().to_string(),
    };
    ("LD_PRELOAD", libraries)
}

#[derive(Debug, Default)]
pub struct Linked {
    pub ax25_libraries: BTreeMap<String, usize>,
    pub needing_none: Vec<String>,
}

pub fn linked_programs() -> Linked {
    let mut linked = Linked::default();
    for prefix in [ax25_apps(), ax25_tools(), fpac()] {
        for directory in ["bin", "sbin"] {
            for entry in std::fs::read_dir(prefix.join(directory)).unwrap() {
                let file = entry.unwrap().path();
                if !is_elf(&file) {
                    continue;
                }
                let libraries = program::ax25_libraries_needed(&file);
                if libraries.is_empty() {
                    let name = file.file_name().unwrap().to_string_lossy();
                    linked.needing_none.push(format!("{directory}/{name}"));
                }
                for library in libraries {
                    *linked.ax25_libraries.entry(library).or_default() += 1;
                }
            }
        }
    }
    linked.needing_none.sort();
    linked
}

fn is_elf(file: &Path) -> bool {
    let mut magic = [0; 4];
    let read = File::open(file).and_then(|mut file| file.read_exact(&mut magic));
    read.is_ok() && magic == *b"\x7fELF"
}

pub const PATIENCE: Duration = Duration::from_secs(10);

pub struct Lsockemud {
    pub lsockemud: ChildGuard,
    _stationd: Stationd,
    pub packetd: Packetd,
    pub ether: Ether,
    pub socket: PathBuf,
    pub libax25: PathBuf,
    pub bins: Bins,
    pub dir: LogDir,
}

impl Lsockemud {
    pub fn start() -> Self {
        let started = Self::start_as(with_a_node, "");
        started.remove_ports_file("nrports");
        started.remove_ports_file("rsports");
        started
    }

    pub fn calling_past_the_alarm() -> Self {
        let started = Self::start_with(&PAST_THE_ALARM, with_a_node, "");
        started.remove_ports_file("nrports");
        started.remove_ports_file("rsports");
        started
    }

    pub fn node_calling_past_the_alarm(neighbor: &str) -> Self {
        Self::node_neighboring_with(&PAST_THE_ALARM, neighbor)
    }

    pub fn rose_calling_past_the_alarm() -> Self {
        let user = format!("user {} \"{ROSE_USER}\"\n", rustix::process::getuid().as_raw());
        Self::rose_with(&PAST_THE_ALARM, &user)
    }

    pub fn node() -> Self {
        Self::node_with(Netrom::every(1))
    }

    pub fn node_with(netrom: Netrom) -> Self {
        let started = Self::start_as(|station| station.block(&netrom.kdl()), "");
        std::fs::write(started.libax25.join("etc/ax25/nrports"), NRPORTS).unwrap();
        started.remove_ports_file("rsports");
        started
    }

    pub fn node_neighboring(neighbor: &str) -> Self {
        Self::node_neighboring_with(&DEFAULTS, neighbor)
    }

    fn node_neighboring_with(timers: &Timers, neighbor: &str) -> Self {
        let route = format!("route \"{neighbor}\" port=\"vhf\" quality=200");
        let netrom = Netrom::every(1);
        let block =
            netrom.kdl().replacen("netrom {", &format!("netrom {{\n    {}", timers.netrom), 1);
        let started =
            Self::start_with(timers, |station| station.block(&block).netrom_route(&route), "");
        std::fs::write(started.libax25.join("etc/ax25/nrports"), NRPORTS).unwrap();
        started.remove_ports_file("rsports");
        started
    }

    pub fn associated() -> Self {
        let user = format!("user {} \"{ROSE_USER}\"\n", rustix::process::getuid().as_raw());
        let started = Self::start_as(with_a_node, &user);
        started.remove_ports_file("nrports");
        started.remove_ports_file("rsports");
        started
    }

    pub fn rose() -> Self {
        let user = format!("user {} \"{ROSE_USER}\"\n", rustix::process::getuid().as_raw());
        Self::rose_with(&DEFAULTS, &user)
    }

    pub fn rose_without_association() -> Self {
        Self::rose_with(&DEFAULTS, "")
    }

    pub fn rose_without_association_calling_past_the_alarm() -> Self {
        Self::rose_with(&PAST_THE_ALARM, "")
    }

    pub fn rose_unrouted() -> Self {
        let user = format!("user {} \"{ROSE_USER}\"\n", rustix::process::getuid().as_raw());
        Self::start_rose(
            &DEFAULTS,
            |station| rose_node(with_a_node(station), NEAR_X121, DEFAULTS.rose, ""),
            &user,
        )
    }

    fn rose_with(timers: &Timers, users: &str) -> Self {
        let node = RoseNode { address: NEAR_X121, neighbor: "KZ2Y", neighbor_address: FAR_X121 };
        Self::start_rose(
            timers,
            |station| node.configured(with_a_node(station), timers.rose),
            users,
        )
    }

    fn start_rose(
        timers: &Timers,
        configured: impl FnOnce(Station) -> Station,
        users: &str,
    ) -> Self {
        let started = Self::start_with(timers, configured, &format!("{ROSE_INTERFACE}{users}"));
        std::fs::write(started.libax25.join("etc/ax25/nrports"), NRPORTS).unwrap();
        std::fs::write(started.libax25.join("etc/ax25/rsports"), RSPORTS).unwrap();
        started
    }

    pub fn environment(&self) -> [(&'static str, PathBuf); 2] {
        [
            (rax25_wire::SOCKET_VARIABLE, self.socket.clone()),
            ("RAX25_CONFIG_DIRECTORY", self.libax25.join("etc/ax25")),
        ]
    }

    pub fn assignments(&self) -> String {
        self.environment().map(|(name, value)| format!("{name}={}", value.display())).join(" ")
    }

    fn remove_ports_file(&self, name: &str) {
        match std::fs::remove_file(self.libax25.join("etc/ax25").join(name)) {
            Err(why) if why.kind() != std::io::ErrorKind::NotFound => panic!("{name}: {why}"),
            _ => {}
        }
    }

    fn start_as(configured: impl FnOnce(Station) -> Station, extra_config: &str) -> Self {
        Self::start_with(&DEFAULTS, configured, extra_config)
    }

    fn start_with(
        timers: &Timers,
        configured: impl FnOnce(Station) -> Station,
        extra_config: &str,
    ) -> Self {
        let libax25 = env_path("LIBAX25_PREFIX");
        let bins = Bins::from_env();
        let dir = log_dir();
        let ether = Ether::start(&bins, &dir, &["2m", "40m"]);
        let station = configured(
            Station::new("KZ2X", &ether.at)
                .port_with("vhf", "2m", timers.link)
                .port("hf", "40m")
                .reserve_netrom("KZ2X-2"),
        );
        let packetd = Packetd::start(&bins, &dir, "kz2x", &station);

        let socket = socket_at(&dir, "lsockemud.sock");
        let (mut command, stationd) = as_stationd_starts(
            packetd.client.url().parse().unwrap(),
            &packetd.control,
            &socket,
            &format!("{INTERFACES}{extra_config}"),
        );
        command.env("RUST_LOG", "lsockemud=debug");
        let lsockemud = spawn_command(command, &dir.join("lsockemud.log"));
        lsockemud.says("lsockemud up", PATIENCE);
        lsockemud.says("packetd attached", PATIENCE);

        let etc_ax25 = libax25.join("etc/ax25");
        std::fs::create_dir_all(&etc_ax25).unwrap();
        std::fs::write(etc_ax25.join("axports"), AXPORTS).unwrap();
        Self { lsockemud, _stationd: stationd, packetd, ether, socket, libax25, bins, dir }
    }
}

pub fn as_stationd_starts(
    packetd: dial::Address,
    control: &Path,
    socket: &Path,
    configured: &str,
) -> (std::process::Command, Stationd) {
    let stanza = format!(
        "lsockemud {{\ncontrol unix \"{}\"\nsocket \"{}\"\n{configured}\n}}\n",
        control.display(),
        socket.display()
    );
    let mut command = std::process::Command::new(Bins::from_env().bin("lsockemud"));
    let stationd = Stationd::starting(&mut command, &stanza, packetd);
    (command, stationd)
}

fn with_a_node(station: Station) -> Station {
    station.block(&Netrom::every(3600).kdl())
}

pub async fn neighbor_added(at: &Packetd, address: &str, via: &[&str], options: NeighborOptions) {
    let control = control(at);
    let via = via.iter().map(|&digipeater| id(digipeater)).collect();
    let neighbor = Neighbor {
        port: "vhf".parse::<port::Name>().unwrap(),
        address: id(address),
        via: ax25::wire::Path::new(via).unwrap(),
        mode: None,
        netrom: None,
        max_calls: None,
        options,
    };
    control.neighbor_add(neighbor).await.unwrap_or_else(|why| panic!("{address}: {why}"));
}

pub fn librax25() -> &'static Path {
    static BUILT: LazyLock<PathBuf> = LazyLock::new(|| {
        let built = env_path("PACKETD_BIN");
        assert!(
            built.join("librax25.so").is_file(),
            "{} holds no built librax25.so; run tools/interop.sh",
            built.display()
        );
        built
    });
    &BUILT
}

pub fn compiled(
    dir: &Path,
    program: &str,
    include: &[PathBuf],
    libraries: &[(&Path, &str)],
) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/lsockemud/c/{program}.c"));
    compiled_from(&source, dir, include, libraries)
}

pub fn compiled_from(
    source: &Path,
    dir: &Path,
    include: &[PathBuf],
    libraries: &[(&Path, &str)],
) -> PathBuf {
    let executable = dir.join(source.file_stem().unwrap());
    let mut arguments = Vec::new();
    for directory in include {
        arguments.extend(["-I".into(), directory.into()]);
    }
    for (directory, library) in libraries {
        arguments.extend(program::dynamic(directory, library));
    }
    program::compile(source, &executable, &arguments);
    executable
}

pub fn shared(dir: &Path, library: &str) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/lsockemud/c/{library}.c"));
    let shared = dir.join(format!("lib{library}.so"));
    program::compile(&source, &shared, &["-shared".into(), "-fPIC".into()]);
    shared
}

fn control(at: &Packetd) -> Control {
    let socket = dial::SocketPath::new(&at.control).unwrap();
    Control::over(dial::dial_lazy(&socket.into()))
}

async fn client(client_socket: &str) -> Handle {
    let channel = dial::dial(&client_socket.parse().unwrap()).await.unwrap();
    Handle::register(channel).await.unwrap()
}

fn name(callsign: &str) -> ax25::wire::Name {
    ax25::wire::Name::new(callsign.parse::<station::Id>().unwrap().into(), vec![])
}

fn dial(to: &str) -> ax25::wire::Dial {
    dial_through(to, &[])
}

fn dial_through(to: &str, via: &[&str]) -> ax25::wire::Dial {
    let via = via.iter().map(|&digipeater| id(digipeater)).collect();
    ax25::wire::Dial {
        destination: to.parse::<station::Id>().unwrap(),
        ssid: None,
        via: ax25::wire::Path::new(via).unwrap(),
        port: Some("vhf".parse::<port::Name>().unwrap()),
        mode: None,
        options: Settings::default(),
        behalf: None,
    }
}

pub struct Caller<P: Calls = Ax25> {
    _client: Handle,
    circuit: Circuit<P>,
}

impl Caller {
    pub async fn call(far: &Packetd, from: &str, to: &str) -> Self {
        let client = client(&far.client.url()).await;
        let circuit = timeout(PATIENCE, client.call::<Ax25>(name(from), dial(to)))
            .await
            .expect("the call is answered in time")
            .unwrap_or_else(|why| panic!("{from} calls {to}: {why}"));
        Self { _client: client, circuit }
    }

    pub async fn call_until_answered(far: &Packetd, from: &str, to: &str) -> Self {
        Self::call_through_until_answered(far, from, to, &[]).await
    }

    pub async fn call_through_until_answered(
        far: &Packetd,
        from: &str,
        to: &str,
        via: &[&str],
    ) -> Self {
        Self::placed_until_answered(far, from, dial_through(to, via)).await
    }

    pub async fn call_through_with_every_pid_until_answered(
        far: &Packetd,
        from: &str,
        to: &str,
        via: &[&str],
    ) -> Self {
        let options = Settings::new(vec![ax25::wire::Setting::EveryPid(true)]).unwrap();
        let dial = ax25::wire::Dial { options, ..dial_through(to, via) };
        Self::placed_until_answered(far, from, dial).await
    }

    async fn placed_until_answered(far: &Packetd, from: &str, dial: ax25::wire::Dial) -> Self {
        let to = dial.destination;
        let client = client(&far.client.url()).await;
        let call = async || client.call::<Ax25>(name(from), dial.clone()).await;
        let circuit = tried_async(PATIENCE, async || match call().await {
            Err(NotConnected::Failed(Cause::Protocol(ax25::wire::NotConnected::Refused))) => {
                Err(format!("{to} refuses the call"))
            }
            placed => Ok(placed),
        })
        .await
        .and_then(|placed| placed.map_err(|why| why.to_string()))
        .unwrap_or_else(|why| panic!("{from} calls {to}: {why}"));
        Self { _client: client, circuit }
    }

    pub fn called(&self) -> station::Id {
        self.circuit.established().remote
    }

    pub async fn send_under(&self, packet: ax25::wire::Under) {
        self.circuit.writer().send_under(packet).await.unwrap();
    }

    pub async fn heard_under(&mut self) -> ax25::wire::Under {
        match timeout(PATIENCE, self.circuit.recv()).await.expect("the far end sends or closes") {
            Received::Under(packet) => packet,
            other => panic!("not a packet with its PID: {other:?}"),
        }
    }
}

impl Caller<NetromCalls> {
    pub async fn netrom(far: &Packetd, user: &str, to: netrom::wire::Called) -> Self {
        let client = client(&far.client.url()).await;
        let from = netrom::wire::Name::CallsOnly;
        let dial = netrom::wire::Dial {
            destination: to,
            user: id(user),
            through: None,
            options: Settings::default(),
        };
        let circuit = timeout(PATIENCE, client.call::<NetromCalls>(from, dial))
            .await
            .expect("the call is answered in time")
            .unwrap_or_else(|why| panic!("{user} calls {to:?}: {why}"));
        Self { _client: client, circuit }
    }

    pub fn called(&self) -> netrom::wire::Address {
        self.circuit.established().remote
    }
}

impl Caller<RoseCalls> {
    pub async fn rose(far: &Packetd, user: &str, to: &str, called: &str) -> Self {
        let client = client(&far.client.url()).await;
        let dial = rose::wire::Dial {
            destination: x121(to),
            called: Some(id(called)),
            via: rose::wire::Digipeaters::DIRECT,
            options: Settings::default(),
            user_data: rose::wire::UserData::default(),
        };
        let circuit = timeout(PATIENCE, client.call_rose(id(user), dial))
            .await
            .expect("the call is answered in time")
            .unwrap_or_else(|why| panic!("{user} calls {called} at {to}: {why}"));
        Self { _client: client, circuit }
    }

    pub fn called(&self) -> rose::wire::Party {
        self.circuit.established().remote
    }

    pub fn lci(&self) -> u32 {
        self.circuit.established().lci
    }

    pub async fn received_within(&mut self, patience: Duration) -> Received<RoseCalls> {
        timeout(patience, self.circuit.recv()).await.expect("the far end sends or closes")
    }
}

impl<P: Calls> Caller<P> {
    pub async fn send(&self, text: &'static [u8]) {
        self.circuit.send(Bytes::from_static(text)).await.unwrap();
    }

    pub async fn heard(&mut self) -> Bytes {
        self.next(PATIENCE).await.unwrap_or_else(|closed| panic!("the circuit closed: {closed:?}"))
    }

    pub async fn closed(self) -> Vec<u8> {
        self.closed_within(PATIENCE).await
    }

    pub async fn closed_within(mut self, patience: Duration) -> Vec<u8> {
        let mut heard = Vec::new();
        while let Ok(data) = self.next(patience).await {
            heard.extend_from_slice(&data);
        }
        heard
    }

    async fn next(&mut self, patience: Duration) -> Result<Bytes, Closed<P>> {
        loop {
            match timeout(patience, self.circuit.recv()).await.expect("the far end sends or closes")
            {
                Received::Packet(data) => return Ok(data),
                Received::Closed(closed) => return Err(closed),
                Received::Under(_)
                | Received::Qualified(_)
                | Received::Interrupt(_)
                | Received::Reset(_)
                | Received::Lost(_)
                | Received::Dropped(_)
                | Received::Through(_) => {}
            }
        }
    }
}

pub struct Unconnected {
    client: Handle,
    endpoint: Endpoint<Ax25>,
}

impl Unconnected {
    pub async fn bind(far: &Packetd, callsign: &str) -> Self {
        let client = client(&far.client.url()).await;
        let bind = Bind { name: name(callsign), backlog: None, answer_time: None };
        let endpoint = client.bind::<Ax25>(bind).await.unwrap();
        Self { client, endpoint }
    }

    pub async fn received(&mut self) -> ax25::wire::Received {
        loop {
            let arrival = timeout(PATIENCE, self.endpoint.next())
                .await
                .expect("an unconnected packet arrives")
                .expect("the endpoint stays open");
            match arrival {
                Arrival::Packet(packet) => return packet,
                Arrival::Ring(_)
                | Arrival::Dropped(_)
                | Arrival::PortChanged(_)
                | Arrival::Unanswered(_)
                | Arrival::Abandoned(..)
                | Arrival::Refused(_)
                | Arrival::Handed(_) => {}
            }
        }
    }

    pub async fn send(&self, from: &str, to: &str, info: &'static [u8]) {
        let packet = ax25::wire::Send {
            port: "vhf".parse::<port::Name>().unwrap(),
            source: from.parse::<station::Id>().unwrap(),
            destination: to.parse::<station::Id>().unwrap(),
            via: ax25::wire::Path::DIRECT,
            pid: ax25::wire::ClientPid::TEXT,
            info: Bytes::from_static(info),
            mode: None,
        };
        self.client.send(packet).await.unwrap();
    }
}

pub fn ui(
    source: &str,
    destination: &str,
    info: &'static [u8],
    timestamps_from: &ax25::wire::Received,
) -> ax25::wire::Received {
    let ax25::wire::Received { at, reception, .. } = timestamps_from;
    ax25::wire::Received {
        port: "vhf".parse::<port::Name>().unwrap(),
        at: *at,
        source: source.parse::<station::Id>().unwrap(),
        destination: destination.parse::<station::Id>().unwrap(),
        via: Vec::new(),
        pid: u8::from(ax25::wire::ClientPid::TEXT),
        command: true,
        poll: false,
        info: Bytes::from_static(info),
        reception: *reception,
    }
}

pub struct Conversation<C = station::Id> {
    pub echoed: String,
    pub rest: String,
    pub stderr: String,
    pub status: ExitStatus,
    pub far: Echoed<C>,
}

pub struct Echoed<C = station::Id> {
    pub caller: C,
    pub heard: Vec<Bytes>,
}

pub struct Listener<P: Calls> {
    _client: Handle,
    endpoint: Endpoint<P>,
}

pub async fn converse(near: &Lsockemud, far: &Packetd) -> Conversation {
    converse_through(call_program(), near, far).await
}

pub async fn converse_through(call: Command, near: &Lsockemud, far: &Packetd) -> Conversation {
    let echo = Listener::ax25(&far.client.url(), "KZ2Y").await;
    let echoed = tokio::spawn(async move {
        let Echoed { caller, heard } = echo.echo().await;
        Echoed { caller: caller.remote, heard }
    });
    talk(call, near, &["-r", "-S", "vhf", "KZ2Y"], echoed).await
}

pub fn far_station(near: &Lsockemud) -> Packetd {
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    Packetd::start(&near.bins, &near.dir, "kz2y", &station)
}

pub fn far_node(near: &Lsockemud) -> Packetd {
    let station =
        Station::new("KZ2Y", &near.ether.at).port("vhf", "2m").block(&Netrom::every(1).kdl());
    Packetd::start(&near.bins, &near.dir, "kz2y", &station)
}

pub fn far_rose_node(near: &Lsockemud) -> Packetd {
    let node = RoseNode { address: FAR_X121, neighbor: "KZ2X", neighbor_address: NEAR_X121 };
    let station =
        node.configured(Station::new("KZ2Y", &near.ether.at), DEFAULTS.rose).port("vhf", "2m");
    Packetd::start(&near.bins, &near.dir, "kz2y", &station)
}

pub fn far_rose_node_unrouted(near: &Lsockemud) -> Packetd {
    let station = rose_node(Station::new("KZ2Y", &near.ether.at), FAR_X121, DEFAULTS.rose, "");
    Packetd::start(&near.bins, &near.dir, "kz2y", &station.port("vhf", "2m"))
}

pub async fn rose_role_toward(at: &Packetd, neighbor: &str) -> rose::wire::Role {
    let neighbors = client(&at.client.url()).await.neighbors().await.unwrap();
    let status = neighbors.into_iter().find(|status| status.neighbor.address == id(neighbor));
    status.and_then(|status| status.rose).expect("a ROSE neighbor").role
}

pub async fn rose_route_added(at: &Packetd, address: &str, neighbor: &str) {
    let control = control(at);
    let route = rose::wire::Route {
        prefix: x121(address),
        digits: urf::packet::wire::Bounded::new(10).unwrap(),
        neighbor: id(neighbor),
        port: "vhf".parse::<port::Name>().unwrap(),
    };
    control
        .route_add(RouteAdd::Rose(route))
        .await
        .unwrap_or_else(|why| panic!("{address} via {neighbor}: {why}"));
}

struct RoseNode<'a> {
    address: &'a str,
    neighbor: &'a str,
    neighbor_address: &'a str,
}

impl RoseNode<'_> {
    fn configured(&self, station: Station, timers: &str) -> Station {
        let Self { address, neighbor, neighbor_address } = self;
        let route = format!("route \"{neighbor_address}\" via=\"{neighbor}\" port=\"vhf\"");
        rose_node(station, address, timers, &route)
    }
}

fn rose_node(station: Station, address: &str, timers: &str, route: &str) -> Station {
    station.block(&format!("rose {{\n    {timers}\n}}\n")).rose(address, route)
}

pub async fn learned(at: &Packetd, node: &str) {
    let client = client(&at.client.url()).await;
    let node = id(node);
    tried_async(Duration::from_secs(30), async || {
        let routes = client.routes().await.map_err(|why| why.to_string())?;
        let known = routes.destinations.iter().any(|destination| destination.station == node);
        known.then_some(()).ok_or_else(|| format!("{node} is not among {routes:?}"))
    })
    .await
    .unwrap_or_else(|why| panic!("the station never learns {node}: {why}"));
}

pub async fn routed(at: &Packetd, expected: &[(&str, &str, &str, u8)]) {
    let client = client(&at.client.url()).await;
    let mut expected: Vec<(station::Id, Option<Alias>, station::Id, u8)> = expected
        .iter()
        .map(|&(node, alias, neighbor, quality)| {
            (id(node), Some(Alias::new(alias).unwrap()), id(neighbor), quality)
        })
        .collect();
    expected.sort();
    tried_async(Duration::from_secs(30), async || {
        let routes = client.routes().await.map_err(|why| why.to_string())?;
        let mut known: Vec<_> = routes
            .destinations
            .iter()
            .map(|route| {
                let alias = route.aliases.first().cloned();
                (route.station, alias, route.neighbor, route.quality.get())
            })
            .collect();
        known.sort();
        if known == expected { Ok(()) } else { Err(format!("{known:?}")) }
    })
    .await
    .unwrap_or_else(|why| panic!("the station's routes never become {expected:?}: {why}"));
}

pub async fn converse_over_netrom(
    near: &Lsockemud,
    echo: Listener<NetromCalls>,
    called: &str,
) -> Conversation<netrom::wire::Address> {
    let echoed = tokio::spawn(async move {
        let Echoed { caller, heard } = echo.echo().await;
        Echoed { caller: caller.remote, heard }
    });
    talk(call_program(), near, &["-r", "-S", "netrom", called], echoed).await
}

pub async fn converse_over_rose(
    near: &Lsockemud,
    echo: Listener<RoseCalls>,
    called: &str,
    address: &str,
) -> Conversation<rose::wire::Party> {
    let echoed = tokio::spawn(async move {
        let Echoed { caller, heard } = echo.echo().await;
        Echoed { caller: caller.remote, heard }
    });
    talk(call_program(), near, &["-r", "-S", "rose", called, address], echoed).await
}

pub fn call_program() -> Command {
    let mut call = Command::new(ax25_apps().join("bin/call"));
    call.envs(preload_variable());
    call
}

async fn talk<C>(
    mut call: Command,
    near: &Lsockemud,
    arguments: &[&str],
    echoed: tokio::task::JoinHandle<Echoed<C>>,
) -> Conversation<C> {
    let mut call = call
        .args(arguments)
        .envs(near.environment())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("call starts");
    let mut stdin = call.stdin.take().unwrap();
    let mut stdout = BufReader::new(call.stdout.take().unwrap());

    stdin.write_all(b"hello from call\n").await.unwrap();
    let mut line = String::new();
    timeout(PATIENCE, stdout.read_line(&mut line))
        .await
        .expect("call prints what the far station sends back")
        .unwrap();

    drop(stdin);
    let mut rest = String::new();
    timeout(PATIENCE, stdout.read_to_string(&mut rest))
        .await
        .expect("call closes its output")
        .unwrap();
    let output = timeout(PATIENCE, call.wait_with_output()).await.expect("call exits").unwrap();
    let far = timeout(PATIENCE, echoed).await.expect("the circuit closes").unwrap();
    Conversation {
        echoed: line,
        rest,
        stderr: String::from_utf8(output.stderr).unwrap(),
        status: output.status,
        far,
    }
}

fn id(callsign: &str) -> station::Id {
    callsign.parse().unwrap()
}

impl Listener<Ax25> {
    pub async fn ax25(client_socket: &str, callsign: &str) -> Self {
        let client = client(client_socket).await;
        let bind = Bind { name: name(callsign), backlog: None, answer_time: None };
        let endpoint = client.bind::<Ax25>(bind).await.unwrap();
        Self { _client: client, endpoint }
    }

    pub async fn join_two_callers(mut self) {
        let mut first = self.answered().await;
        let mut second = self.answered().await;
        let (to_first, to_second) = (first.writer(), second.writer());
        loop {
            let (received, other) = tokio::select! {
                received = first.recv() => (received, &to_second),
                received = second.recv() => (received, &to_first),
            };
            match received {
                Received::Packet(data) => other.send(data).await.unwrap(),
                Received::Closed(_) => return,
                Received::Under(_)
                | Received::Reset(_)
                | Received::Lost(_)
                | Received::Dropped(_) => {}
            }
        }
    }
}

impl Listener<NetromCalls> {
    pub async fn netrom(client_socket: &str, callsign: &str, alias: Option<&str>) -> Self {
        let client = client(client_socket).await;
        let advertise = alias
            .map(|alias| netrom::wire::Advertisement {
                alias: Alias::new(alias).unwrap(),
                quality: Quality::MAX,
            })
            .into_iter()
            .collect();
        let name = netrom::wire::Name::Station { id: id(callsign), advertise };
        let bind = Bind { name, backlog: None, answer_time: None };
        let endpoint = client.bind::<NetromCalls>(bind).await.unwrap();
        Self { _client: client, endpoint }
    }
}

impl Listener<RoseCalls> {
    pub async fn rose(client_socket: &str, callsign: &str, address: &str) -> Self {
        let client = client(client_socket).await;
        let name = rose::wire::Name::new(rose::wire::Station {
            address: x121(address),
            ax25: id(callsign),
        });
        let bind = Bind { name, backlog: None, answer_time: None };
        let endpoint = client.bind::<RoseCalls>(bind).await.unwrap();
        Self { _client: client, endpoint }
    }

    pub async fn echo_a_qualified_packet(mut self) -> Bytes {
        let mut circuit = self.answered().await;
        let heard = match circuit.recv().await {
            Received::Qualified(data) => data,
            other => panic!("not Qualified data: {other:?}"),
        };
        circuit.writer().send_qualified(heard.clone()).await.unwrap();
        while !matches!(circuit.recv().await, Received::Closed(_)) {}
        heard
    }

    pub async fn clear_after_a_packet(mut self, cause: rose::wire::Cause) -> Bytes {
        let mut circuit = self.answered().await;
        let heard = loop {
            match circuit.recv().await {
                Received::Packet(data) => break data,
                Received::Closed(closed) => panic!("the circuit closed first: {closed:?}"),
                Received::Under(_)
                | Received::Qualified(_)
                | Received::Interrupt(_)
                | Received::Reset(_)
                | Received::Lost(_)
                | Received::Dropped(_)
                | Received::Through(_) => {}
            }
        };
        circuit.disconnect(Some(cause)).await;
        heard
    }
}

pub fn x121(address: &str) -> urf::rose::Address {
    address.parse().unwrap()
}

impl<P: Calls> Listener<P> {
    async fn answered(&mut self) -> Circuit<P> {
        let mut rung = loop {
            match self.endpoint.next().await.expect("a call rings") {
                Arrival::Ring(rung) => break rung,
                Arrival::Packet(_)
                | Arrival::Dropped(_)
                | Arrival::PortChanged(_)
                | Arrival::Unanswered(_)
                | Arrival::Abandoned(..)
                | Arrival::Refused(_)
                | Arrival::Handed(_) => {}
            }
        };
        rung.answer(Settings::default()).await.expect("the call is answered")
    }

    pub async fn echo(self) -> Echoed<P::Established> {
        self.echo_counting_frames().await.0
    }

    pub async fn echo_counting_frames(mut self) -> (Echoed<P::Established>, u64) {
        let mut circuit = self.answered().await;
        let caller = circuit.established().clone();
        let mut heard = Vec::new();
        let mut frames = 0;
        loop {
            match circuit.recv().await {
                Received::Packet(data) => {
                    heard.push(data.clone());
                    let status =
                        circuit.status().await.expect("packetd gives the circuit's status");
                    frames = status.figures.frames_received;
                    circuit.send(data).await.unwrap();
                }
                Received::Closed(_) => return (Echoed { caller, heard }, frames),
                Received::Under(_)
                | Received::Qualified(_)
                | Received::Interrupt(_)
                | Received::Reset(_)
                | Received::Lost(_)
                | Received::Dropped(_)
                | Received::Through(_) => {}
            }
        }
    }
}

pub struct Heard {
    _client: Handle,
    monitor: Monitor,
}

impl Heard {
    pub async fn on_vhf(at: &Packetd, from: &str, to: &str) -> Self {
        let client = client(&at.client.url()).await;
        let filter = Ax25Filter {
            sources: vec![id(from).into()],
            destinations: vec![id(to).into()],
            pids: Vec::new(),
            kinds: Vec::new(),
        };
        let watch = Watch {
            watched: Watched::Frames,
            ports: vec!["vhf".parse::<port::Name>().unwrap()],
            directions: vec![Direction::Received],
            ax25: Some(filter),
            arngll: None,
        };
        let monitor = client.monitor(watch).await.unwrap();
        Self { _client: client, monitor }
    }

    pub async fn frame(&mut self) -> Frame {
        loop {
            let event = timeout(PATIENCE, self.monitor.next())
                .await
                .expect("a frame is heard in time")
                .expect("packetd goes on monitoring");
            if let Event::Observed(observed) = event
                && let monitor::wire::Frame::Ax25(seen) = observed.frame
            {
                return seen.frame;
            }
        }
    }
}

impl Heard {
    pub async fn rose_data(&mut self, octets: usize) -> Vec<usize> {
        let mut lengths = Vec::new();
        while lengths.iter().sum::<usize>() < octets {
            let packet = self.frame().await.info;
            if let Ok(Packet { body: PacketBody::Data { data, .. }, .. }) = Packet::parse(&packet) {
                lengths.push(data.len());
            }
        }
        lengths
    }
}

pub fn service_command(near: &Lsockemud, program: &Path) -> String {
    service_command_preloading(near, program, preload().as_deref())
}

pub fn unlinked_service_command(near: &Lsockemud, program: &Path) -> String {
    let librax25 = librax25().join("librax25.so");
    service_command_preloading(near, program, Some(&librax25))
}

fn service_command_preloading(near: &Lsockemud, program: &Path, library: Option<&Path>) -> String {
    let preload =
        library.map(|library| format!("LD_PRELOAD={} ", library.display())).unwrap_or_default();
    format!("/usr/bin/env env {preload}{} {}", near.assignments(), program.display())
}

#[derive(Debug, PartialEq, Eq)]
pub struct Exited {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
}

impl Exited {
    pub fn succeeded(stdout: &str) -> Self {
        Self { stdout: stdout.to_owned(), stderr: String::new(), code: Some(0) }
    }

    pub fn failed(stderr: &str) -> Self {
        Self { stdout: String::new(), stderr: stderr.to_owned(), code: Some(1) }
    }
}

impl From<Output> for Exited {
    fn from(output: Output) -> Self {
        Self {
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            code: output.status.code(),
        }
    }
}

pub fn ax25_tool(near: &Lsockemud, program: &str, arguments: &[&str]) -> Exited {
    let program = ax25_tools().join(program);
    run(near, &program, arguments)
}

pub fn proc_net(near: &Lsockemud, file: &str) -> String {
    let path = format!("/proc/net/{file}");
    let librax25 = librax25().join("librax25.so");
    let cat = started_preloading(near, Path::new("cat"), &[&path], Some(&librax25));
    let cat = Exited::from(cat.wait_exit(PATIENCE));
    assert_eq!(cat.stderr, "");
    assert_eq!(cat.code, Some(0), "cat {path}");
    cat.stdout
}

const T3_LEFT_AFTER_DEVICE: usize = 11;
const IDLE_LEFT_AFTER_DEVICE: usize = 13;

fn running(left: &str) -> &str {
    if left == "0" { left } else { "running" }
}

fn line_with_time_left_as_running(line: &str) -> String {
    let fields: Vec<&str> = line.split(' ').collect();
    let device = fields.iter().position(|field| *field == "ax0");
    let time_left_is_at = |at| {
        device.is_some_and(|device| {
            at == device + T3_LEFT_AFTER_DEVICE || at == device + IDLE_LEFT_AFTER_DEVICE
        })
    };
    let shown: Vec<String> = fields
        .iter()
        .enumerate()
        .map(|(at, field)| match field.split_once('=') {
            Some((name @ ("t3timer" | "idletimer"), left)) => format!("{name}={}", running(left)),
            None if time_left_is_at(at) => running(field).to_owned(),
            _ => (*field).to_owned(),
        })
        .collect();
    shown.join(" ")
}

pub fn ax25_time_left_as_running(sockets: &str) -> String {
    let lines: Vec<String> = sockets.split('\n').map(line_with_time_left_as_running).collect();
    lines.join("\n")
}

pub fn run(near: &Lsockemud, program: &Path, arguments: &[&str]) -> Exited {
    Exited::from(started(near, program, arguments).wait_exit(PATIENCE))
}

pub fn started(near: &Lsockemud, program: &Path, arguments: &[&str]) -> ChildGuard {
    started_preloading(near, program, arguments, preload().as_deref())
}

fn started_preloading(
    near: &Lsockemud,
    program: &Path,
    arguments: &[&str],
    library: Option<&Path>,
) -> ChildGuard {
    let name = program.file_name().unwrap().to_str().unwrap();
    let [socket, config] = near.environment();
    let mut environment =
        vec![(socket.0, socket.1.to_str().unwrap()), (config.0, config.1.to_str().unwrap())];
    environment.extend(library.map(|library| ("LD_PRELOAD", library.to_str().unwrap())));
    spawn_with(program, arguments, &near.dir.join(format!("{name}.log")), &environment)
}

pub struct Background {
    pub started: Exited,
    log: PathBuf,
    daemon: Daemon,
}

impl Background {
    pub fn start(near: &Lsockemud, program: &Path, arguments: &[&str]) -> Self {
        Self::start_in(near, program, program, arguments)
    }

    pub fn start_in(near: &Lsockemud, daemon: &Path, program: &Path, arguments: &[&str]) -> Self {
        let name = daemon.file_name().unwrap().to_str().unwrap();
        let log = near.dir.join(format!("{name}.syslog"));
        std::fs::File::create(&log).unwrap();
        let preload = preload_variable_with(&shared(&near.dir, "syslog"));
        let said = |stream| near.dir.join(format!("{name}.{stream}"));
        rustix::process::set_child_subreaper(Some(rustix::process::getpid())).unwrap();
        let status = std::process::Command::new(program)
            .args(arguments)
            .envs([preload])
            .envs(near.environment())
            .env("SYSLOG_FILE", &log)
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(said("stdout")).unwrap())
            .stderr(std::fs::File::create(said("stderr")).unwrap())
            .status()
            .unwrap_or_else(|why| panic!("{name}: {why}"));
        let started = Exited {
            stdout: std::fs::read_to_string(said("stdout")).unwrap(),
            stderr: std::fs::read_to_string(said("stderr")).unwrap(),
            code: status.code(),
        };
        Self { started, log, daemon: Daemon::started(name) }
    }

    pub fn logs(&self, line: &str, patience: Duration) {
        polled(patience, || self.logged().lines().any(|logged| logged == line).then_some(()))
            .unwrap_or_else(|| panic!("{line:?} is not in the log:\n{}", self.logged()));
    }

    pub fn logged(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }

    pub fn is_running(&self) -> bool {
        children().contains(&self.daemon.pid)
    }

    pub fn stop(self) -> String {
        let Self { log, daemon, .. } = self;
        drop(daemon);
        std::fs::read_to_string(log).unwrap()
    }
}

pub fn user() -> String {
    let id = std::process::Command::new("id").arg("-un").output().expect("id runs");
    assert!(id.status.success(), "id -un: {}", String::from_utf8_lossy(&id.stderr));
    String::from_utf8(id.stdout).unwrap().trim_end().to_owned()
}

pub struct Ax25d {
    fakeroot: std::process::Child,
    daemon: Daemon,
}

impl Ax25d {
    pub fn start(near: &Lsockemud, conf: &str) -> Self {
        let conf = write_file(&near.dir, "ax25d.conf", conf);
        rustix::process::set_child_subreaper(Some(rustix::process::getpid())).unwrap();
        let fakeroot = std::process::Command::new("fakeroot")
            .args(["--", "sh", "-c", "\"$0\" \"$@\" && exec cat"])
            .arg(ax25_tools().join("sbin/ax25d"))
            .arg("-c")
            .arg(&conf)
            .envs(preload_variable())
            .envs(near.environment())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("fakeroot starts");
        Self { fakeroot, daemon: Daemon::started("ax25d") }
    }

    pub fn serving(near: &Lsockemud, command: &str) -> Self {
        let conf = format!("[vhf]\ndefault * * * * * * - {} {command}\n", user());
        Self::start(near, &conf)
    }

    pub fn stop(self) -> Output {
        let Self { mut fakeroot, daemon } = self;
        drop(daemon);
        drop(fakeroot.stdin.take());
        fakeroot.wait_with_output().unwrap()
    }
}

struct Daemon {
    pid: Pid,
    comm: String,
}

impl Daemon {
    fn started(name: &str) -> Self {
        let expected = format!("{name}\n");
        let pid = polled(PATIENCE, || children().into_iter().find(|&pid| comm(pid) == expected))
            .unwrap_or_else(|| panic!("{name} goes into the background"));
        Self { pid, comm: expected }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        rustix::process::kill_process(self.pid, Signal::TERM).ok();
        rustix::process::waitpid(Some(self.pid), WaitOptions::empty()).ok();
        for orphan in children().into_iter().filter(|&pid| comm(pid) == self.comm) {
            rustix::process::kill_process(orphan, Signal::KILL).ok();
            rustix::process::waitpid(Some(orphan), WaitOptions::empty()).ok();
        }
    }
}

fn children() -> Vec<Pid> {
    let tasks = std::fs::read_dir("/proc/self/task").unwrap();
    let children =
        tasks.map(|task| std::fs::read_to_string(task.unwrap().path().join("children")).unwrap());
    children
        .collect::<Vec<_>>()
        .iter()
        .flat_map(|pids| pids.split_whitespace())
        .map(|pid| Pid::from_raw(pid.parse().unwrap()).unwrap())
        .collect()
}

fn comm(pid: Pid) -> String {
    let comm = Path::new("/proc").join(pid.as_raw_nonzero().to_string()).join("comm");
    std::fs::read_to_string(comm).unwrap_or_default()
}
