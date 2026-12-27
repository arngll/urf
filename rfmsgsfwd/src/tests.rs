// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use rand::SeedableRng;
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use messagesd::calls::{Ended, Program};
use messagesd::test_util::Served;
use urf::circuit::{Circuit, Received};
use urf::packet::Handle as Packetd;
use urf::packet::double::example::node_identity;
use urf::packet::double::{self, channel};
use urf::packetd::testing::Double;
use urf::station::wire::Client;
use urf_config::MailConfig;
use urf_mail::message;
use urf_mail::message::testing::{NOW, new_message};

use super::given::Given;
use super::*;

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn mail() -> MailConfig {
    let mut w1aw = ForwardRemoteConfig::new(id("W1AW-3"));
    w1aw.via = ForwardVia::Ax25 {
        port: "vhf0".parse::<urf::port::Name>().unwrap(),
        via: vec![id("N0ARY-1")],
    };
    w1aw.connect_script = vec!["C VK2DOT-1".to_owned(), "C W1AW-3".to_owned()];
    MailConfig { forward_remotes: vec![w1aw], ..MailConfig::default() }
}

fn stanza() -> String {
    let mail = mail();
    mail.rfmsgsfwd_stanza(&mail.forward_remotes[0])
}

fn read(arguments: &[&str], variables: &[(&str, &str)]) -> Result<Given, String> {
    let variable = |name: &str| {
        variables.iter().find(|(given, _)| *given == name).map(|(_, value)| (*value).to_owned())
    };
    let arguments = arguments.iter().map(|argument| (*argument).to_owned());
    Given::read(arguments, variable).map_err(|e| e.to_string())
}

#[test]
fn the_program_is_given_the_station_its_client_and_the_partner_it_calls() {
    let stanza = stanza();
    let variables =
        [("URF_STATION", "n7lem"), ("URF_PACKETD_CLIENT", "0ab1"), ("URF_STANZA", &stanza)];
    let client = Client::made([0x0A, 0xB1]);
    let partner = mail().forward_remotes.remove(0);
    assert_eq!(read(&["w1aw-3"], &variables), Ok(Given { station: id("N7LEM"), client, partner }));
}

#[test]
fn one_partner_is_named_and_no_more() {
    let usage = Err("usage: rfmsgsfwd PARTNER".to_owned());
    assert_eq!(read(&[], &[]), usage);
    assert_eq!(read(&["W1AW", "VK2DOT"], &[]), usage);
}

#[test]
fn what_is_missing_or_wrong_is_named() {
    let stanza = stanza();
    let station = ("URF_STATION", "N7LEM");
    let client = ("URF_PACKETD_CLIENT", "0ab1");
    let refused = |partner, variables: &[(&str, &str)]| read(&[partner], variables).unwrap_err();
    assert_eq!(refused("W1AW-3", &[]), "URF_STATION is not set");
    assert_eq!(refused("W1AW-3", &[station]), "URF_PACKETD_CLIENT is not set");
    assert_eq!(refused("W1AW-3", &[station, client]), "URF_STANZA is not set");
    assert_eq!(
        refused("W1AW-3", &[station, ("URF_PACKETD_CLIENT", "xyz")]),
        "URF_PACKETD_CLIENT is not a client's descriptor in hexadecimal"
    );
    assert_eq!(
        refused("VK2DOT", &[station, client, ("URF_STANZA", &stanza)]),
        "URF_STANZA does not describe VK2DOT"
    );
}

async fn refused_first_call(line: &str) -> String {
    let mut partner = ForwardRemoteConfig::new(id("W1AW"));
    partner.connect_script = vec![line.to_owned()];
    let forward = Forward {
        station: id("N7LEM"),
        partner: Arc::new(partner),
        packet: Arc::new(Protocol::none()),
        messages: messagesd::test_util::served().client.forward(),
        now: Timestamp::UNIX_EPOCH,
        rng: StdRng::seed_from_u64(0),
    };
    match forward.run(CancellationToken::new()).await {
        Err(Error::FirstCall { call, .. }) => call,
        other => panic!("the first call was not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_connect_script_that_calls_no_station_first_fails_the_forward() {
    assert_eq!(refused_first_call("C TOOLONGACALL").await, "TOOLONGACALL");
}

#[tokio::test]
async fn a_connect_script_whose_first_call_names_a_port_fails_the_forward() {
    assert_eq!(refused_first_call("C 2 W1AW").await, "2 W1AW");
}

#[derive(Default)]
struct HeldUp {
    begun: Notify,
    released: Notify,
}

#[tonic::async_trait]
impl Program for HeldUp {
    async fn start(
        &self,
        _: &station::Id,
        _: CancellationToken,
    ) -> std::io::Result<Pin<Box<dyn Future<Output = Ended> + Send>>> {
        self.begun.notify_one();
        self.released.notified().await;
        Err(std::io::Error::other("released"))
    }
}

struct Forwarding {
    messagesd: Served,
    held_up: Arc<HeldUp>,
    stopping: CancellationToken,
    forward: JoinHandle<Result<(), Error>>,
}

impl Forwarding {
    fn two_messages_over(packet: Protocol) -> Self {
        let held_up = Arc::new(HeldUp::default());
        let partners = ["W1AW", "K1ABC"].map(|partner| ForwardRemoteConfig::new(id(partner)));
        let station = messagesd::Station {
            mail: MailConfig { forward_remotes: partners.to_vec(), ..MailConfig::default() },
            program: held_up.clone(),
            ..messagesd::test_util::station(&id("N7LEM"))
        };
        let messagesd = messagesd::test_util::served_as(messagesd::test_util::stores(), station);
        for _ in 0..2 {
            let new = new_message(message::Type::Personal, "N7LEM", "VK2DOT", "Lunch", NOW);
            let queued = messagesd.stores.messages.create_message(new, "At noon?\n").unwrap();
            let to = vec![id("W1AW")];
            messagesd.stores.messages.enqueue_for_remotes(queued, to, NOW).unwrap();
        }
        let forward = Forward {
            station: id("N7LEM"),
            partner: Arc::new(ForwardRemoteConfig::new(id("W1AW"))),
            packet: Arc::new(packet),
            messages: messagesd.client.forward(),
            now: Timestamp::UNIX_EPOCH,
            rng: StdRng::seed_from_u64(0),
        };
        let stopping = CancellationToken::new();
        let forward = tokio::spawn(forward.run(stopping.clone()));
        Self { messagesd, held_up, stopping, forward }
    }

    async fn with_both_messages_sent() -> (Self, Circuit) {
        let (calls_tx, mut calls) = mpsc::channel(1);
        let forwarding = Self::two_messages_over(Double::answering(calls_tx).protocol());
        let (_, mut partner) = calls.recv().await.unwrap();
        let says = async |said: &'static [u8]| partner.send(Bytes::from_static(said)).await;
        says(b"[FBB-7.0.10-FHB$]\rW1AW BBS>\r").await.unwrap();
        says(b"FS ++\r").await.unwrap();
        hears(&mut partner, b"Lunch\0", 2).await;
        (forwarding, partner)
    }

    async fn stopped_while_messagesd_is_held_up_over_the_receipts() -> Self {
        let (forwarding, mut partner) = Self::with_both_messages_sent().await;
        let messages = forwarding.messagesd.client.forward();
        tokio::spawn(async move { messages.forward_now(&id("K1ABC")).await });
        forwarding.held_up.begun.notified().await;
        partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;

        forwarding.stopping.cancel();
        let closed = tokio::time::timeout(Duration::from_secs(1), closes(&mut partner)).await;
        closed.expect("the program disconnects before it has told messagesd");
        forwarding
    }

    fn pending(&self) -> Vec<message::Id> {
        self.messagesd.stores.messages.pending_for_remote(&id("W1AW")).unwrap()
    }

    async fn outcomes(&self) -> Vec<(station::Id, u32, u32)> {
        let destinations = self.messagesd.client.hadr.destinations().await.unwrap();
        let partners = destinations.into_iter().flat_map(|history| history.partners);
        partners.map(|p| (p.id, p.success_count, p.fail_count)).collect()
    }
}

async fn hears(partner: &mut Circuit, needle: &[u8], times: usize) {
    let mut heard = Vec::new();
    while heard.windows(needle.len()).filter(|window| *window == needle).count() < times {
        match partner.recv().await {
            Received::Data(data) => heard.extend_from_slice(&data),
            other => panic!("unexpected {other:?} after {heard:?}"),
        }
    }
}

async fn closes(partner: &mut Circuit) {
    while let Received::Data(_) = partner.recv().await {}
}

#[tokio::test(start_paused = true)]
async fn a_program_told_to_stop_confirms_every_message_whose_receipt_it_has_and_reports_no_end() {
    let mut forwarding = Forwarding::stopped_while_messagesd_is_held_up_over_the_receipts().await;
    forwarding.held_up.released.notify_one();
    (&mut forwarding.forward).await.unwrap().unwrap();
    assert_eq!(forwarding.pending(), []);
    assert_eq!(forwarding.outcomes().await, []);
}

#[tokio::test(start_paused = true)]
async fn a_program_told_to_stop_gives_a_messagesd_that_does_not_answer_two_seconds() {
    let mut forwarding = Forwarding::stopped_while_messagesd_is_held_up_over_the_receipts().await;
    let stopped = Instant::now();
    (&mut forwarding.forward).await.unwrap().unwrap();
    assert_eq!(stopped.elapsed().as_secs(), 2);
    assert_eq!(forwarding.pending(), [message::Id(1), message::Id(2)]);
}

#[tokio::test(start_paused = true)]
async fn a_call_that_cannot_be_placed_for_want_of_packetd_reports_no_end() {
    let mut forwarding = Forwarding::two_messages_over(Protocol::none());
    (&mut forwarding.forward).await.unwrap().unwrap();
    assert_eq!(forwarding.pending(), [message::Id(1), message::Id(2)]);
    assert_eq!(forwarding.outcomes().await, []);
}

#[tokio::test(start_paused = true)]
async fn a_program_told_to_stop_while_its_call_is_placed_reports_no_end() {
    let (double, packetd) = double::Double::recording();
    packetd.identity_as(node_identity());
    packetd.hold_calls();
    let client = Packetd::register(channel(double)).await.unwrap();
    let packet = Protocol::over(client, broadcast::channel(4).0).await;
    let mut forwarding = Forwarding::two_messages_over(packet);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(packetd.netrom_connects().len(), 1);

    forwarding.stopping.cancel();
    (&mut forwarding.forward).await.unwrap().unwrap();
    assert_eq!(forwarding.pending(), [message::Id(1), message::Id(2)]);
    assert_eq!(forwarding.outcomes().await, []);
}

#[tokio::test(start_paused = true)]
async fn a_program_told_to_stop_does_not_wait_for_the_partner_to_hang_up_after_fq() {
    let (mut forwarding, mut partner) = Forwarding::with_both_messages_sent().await;
    partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
    hears(&mut partner, b"FQ\r", 1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(forwarding.outcomes().await, []);

    let stopped = Instant::now();
    forwarding.stopping.cancel();
    closes(&mut partner).await;
    (&mut forwarding.forward).await.unwrap().unwrap();
    assert_eq!(stopped.elapsed().as_secs(), 0);
    assert_eq!(forwarding.pending(), []);
    assert_eq!(forwarding.outcomes().await, [(id("W1AW"), 1, 0)]);
}

#[tokio::test(start_paused = true)]
async fn a_program_told_to_stop_while_it_tells_messagesd_the_outcome_waits_two_seconds_more() {
    let (mut forwarding, mut partner) = Forwarding::with_both_messages_sent().await;
    partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
    hears(&mut partner, b"FQ\r", 1).await;
    let messages = forwarding.messagesd.client.forward();
    tokio::spawn(async move { messages.forward_now(&id("K1ABC")).await });
    forwarding.held_up.begun.notified().await;
    partner.disconnect();
    tokio::time::sleep(Duration::from_secs(10)).await;

    let stopped = Instant::now();
    forwarding.stopping.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(60), &mut forwarding.forward).await;
    ended.expect("the program gives up on messagesd").unwrap().unwrap();
    assert_eq!(stopped.elapsed().as_secs(), 2);
    assert_eq!(forwarding.pending(), []);
}
