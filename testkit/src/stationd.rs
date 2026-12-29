// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use station_api::v1::lookup_server::LookupServer;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};

use internet_utils::handler::{Given, Protocol};
use messagesd::store::Stores;
use stationd_session::answering::Answering;
use stationd_session::session::Server;
use stationd_session::station_socket;
use urf::dial::Address;
use urf::station::testing::id;
use urf::stationd::lookup::Service;
use urf::stationd::testing::serving::Listening;
use urf::time::Clock;
use urf_config::programs::Helpers;
use userd_client::sessions::Sessions;

const WITHIN: Duration = Duration::from_secs(20);
const GRACE: Duration = Duration::from_secs(1);

pub struct Station {
    pub users: userd_client::Client,
    pub messagesd: messagesd_client::Client,
    pub store: Stores,
    running: BTreeMap<Service, Address>,
    config: PathBuf,
    services: Vec<Listening>,
    dir: TempDir,
}

fn configure(path: &Path, settings: &str) {
    let text = format!(
        "station {{\n    id \"{}\"\n    storage \":memory:\"\n    sockets \"{}\"\n}}\n{settings}",
        id("N7LEM"),
        path.with_file_name("sockets").display()
    );
    std::fs::write(path, text).expect("the station's configuration");
}

fn bound(path: &Path) -> UnixListener {
    UnixListener::bind(path).expect("a socket for the service")
}

impl Station {
    pub fn running() -> Self {
        Self::running_as("")
    }

    pub fn running_as(settings: &str) -> Self {
        let dir = tempfile::tempdir().expect("a directory for the station");
        let path = dir.path().join("station.kdl");
        configure(&path, settings);
        let config = urf_config::load(&path).expect("the station's configuration");
        let (users_at, messages_at) =
            (dir.path().join("userd.sock"), dir.path().join("messagesd.sock"));
        let userd = userd::test_util::listening(bound(&users_at), Path::new(":memory:"));
        let users_at = Address::Unix(users_at);
        let users = userd_client::Client::at(&users_at);
        let store = messagesd::test_util::stores();
        let messagesd = messagesd::test_util::listening_as(
            bound(&messages_at),
            store.clone(),
            messagesd::Station {
                mail: config.mail().cloned().unwrap_or_default(),
                gateway: config.internet_gateway(),
                users: users.clone(),
                sessions: Sessions::at(&users_at),
                clock: Clock::system(),
                ..messagesd::test_util::station(&id("N7LEM"))
            },
        );
        let messages_at = Address::Unix(messages_at);
        Self {
            users,
            messagesd: messagesd_client::Client::at(&messages_at),
            store,
            running: [(Service::Userd, users_at), (Service::Messagesd, messages_at)].into(),
            config: path,
            services: vec![userd, messagesd],
            dir,
        }
    }

    #[must_use]
    pub fn configured(self, settings: &str) -> Self {
        configure(&self.config, settings);
        self
    }

    #[must_use]
    pub fn with(mut self, service: Service, address: Address) -> Self {
        self.running.insert(service, address);
        self
    }

    #[must_use]
    pub fn away(self, service: Service) -> Self {
        let nobody = Address::Unix(self.dir.path().join("nobody.sock"));
        self.with(service, nobody)
    }

    #[must_use]
    pub fn withholding(
        mut self,
        withheld: &'static [&'static str],
    ) -> (Self, mpsc::UnboundedReceiver<String>) {
        let path = self.dir.path().join("withholding.sock");
        let (userd, asked) = userd::test_util::withholding(bound(&path), withheld);
        self.services.push(userd);
        let address = Address::Unix(path);
        self.users = userd_client::Client::at(&address);
        (self.with(Service::Userd, address), asked)
    }

    fn directory(&self) -> station_socket::Directory {
        self.running.clone().into_iter().collect()
    }

    pub fn sessions(&self) -> Sessions {
        Sessions::at(&self.running[&Service::Userd])
    }

    pub fn server(&self) -> Server {
        Server::new(self.config.clone(), self.sessions(), self.directory(), GRACE)
    }

    pub fn given(
        &self,
        protocol: Protocol,
        stanza: &str,
        remote: SocketAddr,
        local: SocketAddr,
    ) -> Given {
        Given {
            protocol,
            station: id("N7LEM"),
            remote,
            local,
            config: self.config.clone(),
            stanza: stanza.to_owned(),
            tls: None,
        }
    }

    pub fn answering(&self, given: &Given) -> Answering {
        let config = urf_config::load(&given.config).expect("the station's configuration");
        let dir = self.dir.path().to_str().expect("a path in UTF-8");
        let helpers = Helpers::parse(dir).expect("the directory of the programs");
        Answering::new(
            &config,
            &given.config,
            given.remote,
            self.directory(),
            helpers,
            CancellationToken::new(),
        )
        .expect("what answers a caller")
    }

    pub async fn starts(&self, program: &str, protocol: Protocol, stanza: &str) -> Program {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
        let local = listener.local_addr().expect("the listener's address");
        let client = TcpStream::connect(local).await.expect("a connection");
        let (connection, remote) = listener.accept().await.expect("the connection");
        let given = self.given(protocol, stanza, remote, local);
        let (ours, theirs) = UnixStream::pair().expect("a socket pair");
        let ended = CancellationToken::new();
        let router =
            tonic::transport::Server::builder().add_service(LookupServer::new(self.directory()));
        station_socket::serve(router, ours, ended.clone()).expect("the station socket");
        let mut command = Command::new(program);
        let connection = blocking(connection);
        command
            .stdin(Stdio::from(connection.try_clone().expect("a second descriptor")))
            .stdout(Stdio::from(connection))
            .envs(given.variables())
            .kill_on_drop(true);
        urf::stationd::pass(theirs.into(), command.as_std_mut()).expect("descriptor 3");
        let child = command.spawn().expect("the program");
        Program { client, running: Running { child, _station: ended.drop_guard() } }
    }
}

fn blocking(connection: TcpStream) -> OwnedFd {
    let connection = connection.into_std().expect("a standard socket");
    connection.set_nonblocking(false).expect("a blocking socket");
    connection.into()
}

pub struct Program {
    pub client: TcpStream,
    pub running: Running,
}

pub struct Running {
    child: Child,
    _station: DropGuard,
}

impl Running {
    pub fn is_told_to_stop(&self) {
        let pid = self.child.id().and_then(|pid| i32::try_from(pid).ok());
        let pid = pid.and_then(rustix::process::Pid::from_raw).expect("the program runs");
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("a signal");
    }

    pub async fn ended(mut self) -> ExitStatus {
        let ended = tokio::time::timeout(WITHIN, self.child.wait()).await;
        ended.expect("the program ends").expect("the program's status")
    }
}

impl Program {
    pub async fn is_told(&mut self, text: &str) {
        self.client.write_all(text.as_bytes()).await.expect("the program reads");
    }

    pub async fn says(&mut self, until: &str) -> String {
        let mut heard = Vec::new();
        let hearing = async {
            while !heard.ends_with(until.as_bytes()) {
                match self.client.read_u8().await {
                    Ok(byte) => heard.push(byte),
                    Err(_) => break,
                }
            }
        };
        let in_time = tokio::time::timeout(WITHIN, hearing).await.is_ok();
        let heard = String::from_utf8_lossy(&heard).into_owned();
        assert!(in_time && heard.ends_with(until), "no {until:?} in {heard:?}");
        heard
    }

    pub async fn rest(&mut self) -> String {
        let mut heard = Vec::new();
        let hearing = self.client.read_to_end(&mut heard);
        let hung_up = tokio::time::timeout(WITHIN, hearing).await;
        let heard = String::from_utf8_lossy(&heard).into_owned();
        hung_up.expect("the program hangs up").expect(&heard);
        heard
    }

    pub async fn ended(self) -> ExitStatus {
        let Self { client, running } = self;
        let ended = running.ended().await;
        drop(client);
        ended
    }
}
