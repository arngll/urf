// SPDX-License-Identifier: ISC

use tokio::io::AsyncWriteExt;

use internet_utils::handler::Protocol;
use testkit::stationd::{Program, Station};
use urf::packet::double::example::ax25_established;
use urf::packet::double::{Double, serve_at};
use urf::station::testing::who;
use urf::stationd::lookup::Service;

const RELAY: &str = "relay {\n    address \"tcp\" \"127.0.0.1\" 8772\n    \
                     fallback_to_relay #false\n}\n";
const FALLING_BACK: &str = "relay {\n    address \"tcp\" \"127.0.0.1\" 8772\n    \
                            fallback_to_relay #true\n}\n";

async fn station_that_knows_k1abc() -> Station {
    let station = Station::running();
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    station
}

async fn relay(station: &Station, stanza: &str) -> Program {
    station.starts(env!("CARGO_BIN_EXE_relay"), Protocol::Relay, stanza).await
}

#[tokio::test]
async fn the_relay_asks_for_a_password_and_logs_the_user_in_to_forward() {
    let station = station_that_knows_k1abc().await;
    let mut relay = relay(&station, FALLING_BACK).await;
    relay.is_told("K1ABC\r\n").await;
    assert_eq!(relay.says("\r\n").await, "Password :\r\n");
    relay.is_told("hunter2\r\n").await;
    assert_eq!(
        relay.says(">\r\n").await,
        "No CMS connection available — using relay.\r\n[ubb-0.1.0-FHB$]\r\n>\r\n"
    );
    relay.client.shutdown().await.unwrap();
    assert_eq!(relay.rest().await, "");
    assert!(relay.ended().await.success());
}

#[tokio::test]
async fn the_relay_refuses_a_wrong_password() {
    let station = station_that_knows_k1abc().await;
    let mut relay = relay(&station, RELAY).await;
    relay.is_told("K1ABC\r\nwrong\r\n").await;
    assert_eq!(relay.rest().await, "Password :\r\nInvalid password\r\n");
}

#[tokio::test]
async fn a_pat_login_whose_password_is_wrong_is_refused_and_places_no_call() {
    let (double, packetd) = Double::recording();
    packetd.circuits_as(Some(ax25_established()));
    let station = station_that_knows_k1abc().await.with(Service::Packetd, serve_at(double).await);
    let mut relay = relay(&station, RELAY).await;
    relay.is_told("K1ABC\r\nwrong$1$W1AW\r\n").await;
    assert_eq!(relay.rest().await, "Password :\r\nInvalid password\r\n");
    assert!(relay.ended().await.success());
    assert_eq!(packetd.connects().len(), 0);
}

#[tokio::test]
async fn a_pat_login_places_its_call_through_packetd_which_gets_all_the_client_sent() {
    let (double, packetd) = Double::recording();
    packetd.circuits_as(Some(ax25_established()));
    let station = station_that_knows_k1abc().await.with(Service::Packetd, serve_at(double).await);
    let mut relay = relay(&station, RELAY).await;
    relay.is_told("K1ABC\r\nhunter2$1$W1AW\r\n").await;
    assert_eq!(relay.says("W1AW\r\n").await, "Password :\r\nConnected to W1AW\r\n");
    relay.is_told("; PQ: 1234\r").await;
    relay.client.shutdown().await.unwrap();
    assert_eq!(relay.rest().await, "");
    assert!(relay.ended().await.success());
    assert_eq!(packetd.written(0).concat(), b"; PQ: 1234\r");
    assert_eq!(packetd.disconnects(0), 1);
}

#[tokio::test]
async fn a_pat_login_is_told_that_a_station_with_no_packetd_has_none() {
    let station = station_that_knows_k1abc().await;
    let mut relay = relay(&station, RELAY).await;
    relay.is_told("K1ABC\r\nhunter2$0$DOTNOD\r\n").await;
    assert_eq!(relay.rest().await, "Password :\r\nNo packetd attached\r\n");
}

#[tokio::test]
async fn the_relay_hangs_up_when_the_service_it_needs_is_away() {
    let station = Station::running().away(Service::Userd);
    let mut without_userd = relay(&station, RELAY).await;
    assert_eq!(without_userd.rest().await, "");
    assert!(without_userd.ended().await.success());

    let with_a_bbs = station_that_knows_k1abc().await.configured("services {\n    bbs {}\n}\n");
    let station = with_a_bbs.away(Service::Messagesd);
    let mut without_messagesd = relay(&station, RELAY).await;
    without_messagesd.is_told("K1ABC\r\nhunter2\r\n").await;
    assert_eq!(without_messagesd.rest().await, "Password :\r\n");
    assert!(without_messagesd.ended().await.success());
}

#[tokio::test]
async fn a_station_with_no_bbs_answers_a_partners_sid_with_fq_and_hangs_up() {
    let station = station_that_knows_k1abc().await;
    let mut relay = relay(&station, RELAY).await;
    relay.is_told("K1ABC\r\nhunter2\r\n[FBB-7.00-FHB$]\r\n").await;
    assert_eq!(relay.says("FQ\r").await, "Password :\r\n[ubb-0.1.0-FHB$]\r\n>\r\nFQ\r");
    relay.client.shutdown().await.unwrap();
    assert_eq!(relay.rest().await, "");
    assert!(relay.ended().await.success());
}

#[tokio::test]
async fn a_station_with_a_bbs_waits_for_the_partner_to_propose() {
    let station = station_that_knows_k1abc().await.configured("services {\n    bbs {}\n}\n");
    let mut relay = relay(&station, RELAY).await;
    relay.is_told("K1ABC\r\nhunter2\r\n[FBB-7.00-FHB$]\r\n").await;
    assert_eq!(relay.says(">\r\n").await, "Password :\r\n[ubb-0.1.0-FHB$]\r\n>\r\n");
    relay.is_told("FB P K1ABC NOAM N7LEM BID456 4 0\rF> 99\r").await;
    assert_eq!(relay.says("\r").await, "FS +\r");
}
