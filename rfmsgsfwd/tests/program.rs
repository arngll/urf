// SPDX-License-Identifier: ISC

use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use bytes::Bytes;
use messagesd::store::Stores;
use messagesd_client::message::Requester;
use packet_api::v1::ax25::Address as Callsign;
use packet_api::v1::netrom::dial::Destination as Called;
use station_api::v1;

use urf::dial::Address;
use urf::packet::double::example::{netrom_established, node_identity};
use urf::packet::double::{self, Double, Recorder};
use urf::station;
use urf::station::testing::id;
use urf::stationd::testing::serving::Listening;
use urf_config::{AtCall, ForwardRemoteConfig, MailConfig};
use urf_mail::message;
use urf_mail::message::testing::{NOW, new_message};

const WITHIN: Duration = Duration::from_secs(20);
const GREETING: &[u8] = b"[FBB-7.0.10-FHB$]\rW1AW BBS>\r";

struct Directory {
    messagesd: Address,
    packetd: Address,
}

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Directory {
    async fn find(
        &self,
        request: tonic::Request<v1::FindRequest>,
    ) -> Result<tonic::Response<v1::FindReply>, tonic::Status> {
        let service = request.into_inner().service();
        let address = match service {
            v1::Service::Messagesd => self.messagesd.to_string(),
            v1::Service::Packetd => self.packetd.to_string(),
            _ => return Err(tonic::Status::not_found(service.as_str_name())),
        };
        Ok(tonic::Response::new(v1::FindReply { address }))
    }
}

fn mail() -> MailConfig {
    let at = message::At::new("VK2DOT").unwrap();
    let partner = ForwardRemoteConfig {
        at_calls: vec![AtCall::Named(at)],
        ..ForwardRemoteConfig::new(id("W1AW"))
    };
    MailConfig { forward_remotes: vec![partner], ..MailConfig::default() }
}

struct Running {
    child: Child,
    packetd: Recorder,
    messagesd: messagesd_client::Client,
    queued: message::Id,
    station: UnixStream,
    _serving: Listening,
    _sockets: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn queue(
    client: &messagesd_client::Client,
    stores: &Stores,
    runtime: &tokio::runtime::Runtime,
) -> message::Id {
    let new = message::New {
        dst: urf_mail::message::testing::station("KZ2X", "VK2DOT"),
        bid: message::Bid::new("BID1"),
        ..new_message(message::Type::Personal, "N7LEM", "KZ2X", "Lunch", NOW)
    };
    let queued = stores.messages.create_message(new, "At noon?\n").unwrap();
    runtime.block_on(async {
        client.forward().route_pending().await.unwrap();
        assert_eq!(client.messages.pending_for_remote(&id("W1AW")).await.unwrap(), [queued]);
    });
    queued
}

#[derive(Clone, Copy)]
enum Packetd {
    Connects,
    TimesOut,
    IsNotThere,
}

fn started(with: Packetd) -> Running {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let path = sockets.path().join("messagesd.sock");
    let stores = messagesd::test_util::stores();
    let serving = Listening::on("messagesd", UnixListener::bind(&path).unwrap(), {
        let stores = stores.clone();
        move || {
            let station =
                messagesd::Station { mail: mail(), ..messagesd::test_util::station(&id("N7LEM")) };
            messagesd::router(stores, station).unwrap()
        }
    });
    let at = Address::Unix(path);
    let messagesd = {
        let _entered = runtime.enter();
        messagesd_client::Client::at(&at)
    };
    let queued = queue(&messagesd, &stores, &runtime);

    let (double, packetd) = Double::recording();
    packetd.identity_as(node_identity());
    let answers = matches!(with, Packetd::Connects);
    packetd.netrom_circuits_as(answers.then(netrom_established));
    let packetd_at = match with {
        Packetd::Connects | Packetd::TimesOut => runtime.block_on(double::serve_at(double)),
        Packetd::IsNotThere => Address::Unix(sockets.path().join("packetd.sock")),
    };

    let mail = mail();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rfmsgsfwd"));
    command
        .arg("W1AW")
        .env("URF_STATION", "N7LEM")
        .env("URF_STANZA", mail.rfmsgsfwd_stanza(&mail.forward_remotes[0]))
        .stdin(Stdio::null());
    let (ours, theirs) = UnixStream::pair().unwrap();
    urf::stationd::pass(theirs.into(), &mut command).unwrap();
    let child = command.spawn().unwrap();
    let station = ours.try_clone().unwrap();
    let directory = Directory { messagesd: at, packetd: packetd_at };
    let lookup = tonic::transport::Server::builder()
        .add_service(v1::lookup_server::LookupServer::new(directory));
    runtime.spawn(async move { urf::stationd::testing::serve_station(lookup, ours).await });
    Running {
        child,
        packetd,
        messagesd,
        queued,
        station,
        _serving: serving,
        _sockets: sockets,
        runtime,
    }
}

fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WITHIN;
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Running {
    fn ended(&mut self) -> ExitStatus {
        until("the program's end", || self.child.try_wait().unwrap())
    }

    fn written(&self) -> Vec<u8> {
        self.packetd.written(0).concat()
    }

    fn says(&self, needle: &str) -> String {
        until(needle, || {
            let written = String::from_utf8_lossy(&self.written()).into_owned();
            written.contains(needle).then_some(written)
        })
    }

    fn hears(&self, data: &'static [u8]) {
        self.packetd.send_on(0, Bytes::from_static(data));
    }

    fn is_called(&self) {
        until("the call", || (self.packetd.netrom_connects().len() == 1).then_some(()));
    }

    fn proposes(&self) -> Vec<String> {
        let written = self.says("F> ");
        let proposal = written.split('\r').find(|line| line.starts_with("FB ")).unwrap();
        proposal.split(' ').take(6).map(str::to_owned).collect()
    }

    fn header(&self) -> message::Header {
        let header = self.messagesd.messages.get_header(self.queued, Requester::Station);
        self.runtime.block_on(header).unwrap()
    }

    fn pending(&self) -> Vec<message::Id> {
        let partner = id("W1AW");
        let pending = self.messagesd.messages.pending_for_remote(&partner);
        self.runtime.block_on(pending).unwrap()
    }

    fn still_queued(&self) -> bool {
        self.header().forwarded_at.is_none() && self.pending() == [self.queued]
    }

    fn outcomes(&self) -> Vec<(String, station::Id, u32, u32)> {
        let told = |history: messagesd_client::fwd_history::DestinationHistory| {
            let dst = history.dst.to_string();
            history
                .partners
                .into_iter()
                .map(move |p| (dst.clone(), p.id, p.success_count, p.fail_count))
        };
        let destinations = self.runtime.block_on(self.messagesd.hadr.destinations()).unwrap();
        destinations.into_iter().flat_map(told).collect()
    }
}

#[test]
fn the_partner_named_is_called_from_the_station_and_offered_what_is_queued() {
    let running = started(Packetd::Connects);
    running.is_called();
    let dial = running.packetd.netrom_connects().remove(0).dial.unwrap();
    let address = |callsign: &str| Callsign { callsign: callsign.to_owned(), ssid: 0 };
    assert_eq!(dial.user, Some(address("N7LEM")));
    assert_eq!(dial.destination, Some(Called::Node(address("W1AW"))));
    running.hears(GREETING);
    assert_eq!(running.proposes(), ["FB", "P", "N7LEM", "VK2DOT", "KZ2X", "BID1"]);
}

#[test]
fn a_message_the_partner_takes_is_marked_sent_and_messagesd_learns_of_the_delivery() {
    let mut running = started(Packetd::Connects);
    running.is_called();
    running.hears(GREETING);
    running.says("F> ");
    running.hears(b"FS +\r");
    running.says("Lunch\0");
    assert!(running.still_queued());
    running.hears(b"FF\r");
    running.says("FQ\r");
    running.packetd.close(0);
    assert!(running.ended().success());
    assert_eq!(running.header().forwarded_at, Some(NOW));
    assert_eq!(running.pending(), []);
    assert_eq!(running.outcomes(), [("VK2DOT".to_owned(), id("W1AW"), 1, 0)]);
}

#[test]
fn a_partner_that_does_not_answer_is_a_failed_call_and_the_message_stays_queued() {
    let mut running = started(Packetd::TimesOut);
    assert!(running.ended().success());
    assert_eq!(running.packetd.netrom_connects().len(), 1);
    assert!(running.still_queued());
    assert_eq!(running.outcomes(), [("VK2DOT".to_owned(), id("W1AW"), 0, 1)]);
}

#[test]
fn the_program_calls_with_a_packetd_client_of_its_own() {
    let running = started(Packetd::Connects);
    running.is_called();
    assert_eq!(running.packetd.steps(), ["register", "bind"]);
}

#[test]
fn a_packetd_that_is_not_there_is_no_failure_of_the_partners_and_the_message_stays_queued() {
    let mut running = started(Packetd::IsNotThere);
    assert!(running.ended().success());
    assert!(running.still_queued());
    assert_eq!(running.outcomes(), []);
}

#[test]
fn a_program_killed_during_a_forward_leaves_the_message_queued() {
    let mut running = started(Packetd::Connects);
    running.is_called();
    running.hears(GREETING);
    running.says("F> ");
    running.hears(b"FS +\r");
    running.says("Lunch\0");
    running.child.kill().unwrap();
    assert_eq!(running.ended().signal(), Some(9));
    assert!(running.still_queued());
    assert_eq!(running.outcomes(), []);
}

fn assert_a_forward_is_left_in_order_after(stop: impl FnOnce(&Running)) {
    let mut running = started(Packetd::Connects);
    running.is_called();
    running.hears(GREETING);
    running.says("F> ");
    stop(&running);
    until("the disconnect", || (running.packetd.disconnects(0) == 1).then_some(()));
    running.packetd.close(0);
    assert!(running.ended().success());
    assert_eq!(running.packetd.aborts(0), 0);
    assert!(running.still_queued());
    assert_eq!(running.outcomes(), []);
}

#[test]
fn a_program_told_to_stop_disconnects_in_order_and_reports_no_end() {
    assert_a_forward_is_left_in_order_after(|running| {
        let pid = rustix::process::Pid::from_child(&running.child);
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    });
}

#[test]
fn a_program_whose_station_socket_closes_disconnects_in_order_and_reports_no_end() {
    assert_a_forward_is_left_in_order_after(|running| {
        running.station.shutdown(Shutdown::Both).unwrap();
    });
}
