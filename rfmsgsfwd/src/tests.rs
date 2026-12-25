// SPDX-License-Identifier: ISC

use rand::SeedableRng;

use messagesd_client::test_util::recording_forward;
use urf::station::wire::Client;
use urf_config::MailConfig;

use super::given::Given;
use super::*;

fn id(text: &str) -> station::Id {
    station::Id::parse(text).unwrap()
}

fn mail() -> MailConfig {
    let mut w1aw = ForwardRemoteConfig::new(id("W1AW-3"));
    w1aw.via = ForwardVia::Ax25 {
        port: urf::port::Name::parse("vhf0").unwrap(),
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
    let client = Client::new(bytes::Bytes::from_static(&[0x0A, 0xB1]));
    let partner = mail().forward_remotes.remove(0);
    assert_eq!(read(&["w1aw-3"], &variables), Ok(Given { station: id("N7LEM"), client, partner }));
}

#[test]
fn a_station_that_packetd_does_not_know_gives_no_client() {
    let given = read(&["W1AW-3"], &[("URF_STATION", "N7LEM"), ("URF_STANZA", &stanza())]);
    assert_eq!(given.unwrap().client, None);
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
    let refused = |partner, variables: &[(&str, &str)]| read(&[partner], variables).unwrap_err();
    assert_eq!(refused("W1AW-3", &[]), "URF_STATION is not set");
    assert_eq!(refused("W1AW-3", &[station]), "URF_STANZA is not set");
    assert_eq!(
        refused("W1AW-3", &[station, ("URF_PACKETD_CLIENT", "xyz")]),
        "URF_PACKETD_CLIENT is not a client's descriptor in hexadecimal"
    );
    assert_eq!(
        refused("VK2DOT", &[station, ("URF_STANZA", &stanza)]),
        "URF_STANZA does not describe VK2DOT"
    );
}

async fn refused_first_call(line: &str) -> String {
    let mut partner = ForwardRemoteConfig::new(id("W1AW"));
    partner.connect_script = vec![line.to_owned()];
    let (messages, _recorded) = recording_forward(None, |_| panic!("nothing is received"));
    let forward = Forward {
        station: id("N7LEM"),
        partner: Arc::new(partner),
        packet: Arc::new(Protocol::none()),
        messages,
        now: Timestamp::UNIX_EPOCH,
        rng: StdRng::seed_from_u64(0),
    };
    match forward.run().await {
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
