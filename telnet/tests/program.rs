// SPDX-License-Identifier: ISC

use internet_utils::handler::Protocol;
use rustix::net::SendFlags;
use testkit::stationd::{Program, Station};
use tokio::io::AsyncWriteExt as _;
use urf::station::testing::who;
use urf::stationd::lookup::Service;
use userd_client::auth::Flags;

const SERVICES: &str = r#"services {
    spawn "HI" {
        command "/bin/sh" "-c" "echo hello $URF_REMOTE_USER $URF_AUTHENTICATED; read line; echo $line"
        address tcp "127.0.0.1" 8011
        attach "socket"
    }
    spawn "WAITS" {
        command "/bin/sh" "-c" "trap 'echo ended; exit 0' TERM; echo up; while :; do sleep 0.1; done"
        address tcp "127.0.0.1" 8012
        attach "socket"
    }
    spawn "SIZE" {
        command "/bin/sh" "-c" "trap 'stty size; exit 0' WINCH; echo up; while :; do sleep 0.1; done"
        address tcp "127.0.0.1" 8013
        attach "pty"
    }
    spawn "LINES" {
        command "/bin/sh" "-c" "echo up; read first; read second; echo $first, $second"
        address tcp "127.0.0.1" 8014
        attach "pty"
    }
    spawn "OCTETS" {
        command "/bin/sh" "-c" "echo up; while octet=$(od -An -tx1 -N1); do echo $octet; [ $octet = 0d ] && exit; done"
        address tcp "127.0.0.1" 8015
        attach "socket"
    }
}
"#;

const IAC: u8 = 0xFF;
const SB: u8 = 0xFA;
const SE: u8 = 0xF0;
const WILL: u8 = 0xFB;
const NAWS: u8 = 0x1F;
const INTERRUPT_PROCESS: u8 = 0xF4;
const DATA_MARK: u8 = 0xF2;

async fn running() -> Station {
    let station = Station::running().configured(SERVICES);
    station.users.auth.set_password(&who("KZ2X"), "hunter2").await.unwrap();
    station
}

async fn telnet(station: &Station, service: &str, srp: bool) -> Program {
    let stanza = format!(
        "telnet {{\n    service \"{service}\"\n    srp #{srp}\n    \
         unproved_may_transmit #false\n}}\n"
    );
    let mut telnet = station.starts(env!("CARGO_BIN_EXE_telnet"), Protocol::Telnet, &stanza).await;
    telnet.says("user: ").await;
    telnet
}

#[tokio::test]
async fn a_password_reaches_the_service_whose_output_comes_back() {
    let station = running().await;
    let mut telnet = telnet(&station, "HI", false).await;
    telnet.is_told("kz2x\rhunter2\r73\n").await;
    assert_eq!(telnet.rest().await, "kz2x\r\npassword: \r\nhello KZ2X true\n73\n");
    assert!(telnet.ended().await.success());
}

#[tokio::test]
async fn a_user_without_a_password_is_let_in_having_proved_nothing() {
    let station = running().await;
    let mut telnet = telnet(&station, "HI", false).await;
    telnet.is_told("w1aw\r73\n").await;
    assert_eq!(telnet.rest().await, "w1aw\r\nhello W1AW\n73\n");
}

#[tokio::test]
async fn a_failed_login_is_refused_and_the_user_is_asked_again() {
    let station = running().await;
    let mut telnet = telnet(&station, "HI", false).await;
    telnet.is_told("no call\r").await;
    assert_eq!(
        telnet.says("user: ").await,
        "no call\r\nThat is not a callsign. Type the callsign alone, such as W1AW.\r\nuser: "
    );
    telnet.is_told("kz2x\rwrong\r").await;
    assert_eq!(telnet.says("user: ").await, "kz2x\r\npassword: \r\nInvalid password\r\nuser: ");
    station.users.auth.set_flags(&who("KZ2X"), Flags::DISABLED).await.unwrap();
    telnet.is_told("kz2x\rhunter2\r").await;
    assert_eq!(telnet.says("user: ").await, "kz2x\r\npassword: \r\nAccount disabled\r\nuser: ");
}

#[tokio::test]
async fn a_barred_user_who_has_no_password_is_told_so_and_hung_up_on() {
    let station = running().await;
    station.users.auth.set_flags(&who("W1AW"), Flags::DISABLED).await.unwrap();
    let mut telnet = telnet(&station, "HI", false).await;
    telnet.is_told("w1aw\r").await;
    assert_eq!(telnet.rest().await, "w1aw\r\nW1AW is not allowed here.\r\n");
    assert!(telnet.ended().await.success());
}

#[tokio::test]
async fn a_caller_is_told_to_call_again_and_hung_up_on_when_userd_is_not_there() {
    let station = running().await.away(Service::Userd);
    let mut telnet = telnet(&station, "HI", false).await;
    telnet.is_told("w1aw\r").await;
    assert_eq!(
        telnet.rest().await,
        "w1aw\r\nThe station cannot check who you are right now. Call again later.\r\n"
    );
    assert!(telnet.ended().await.success());
}

#[tokio::test]
async fn a_caller_on_the_way_in_is_told_the_station_is_shutting_down() {
    let station = running().await;
    let mut telnet = telnet(&station, "HI", false).await;
    station.sessions().drain().await.unwrap();
    telnet.is_told("w1aw\r").await;
    assert_eq!(telnet.rest().await, "w1aw\r\nThe station is shutting down.\r\n");
}

fn srp_answer(challenge: &str, password: &str) -> String {
    use rand::SeedableRng;
    let mut words = challenge.split_whitespace();
    let mut next = || hex::decode(words.next().unwrap()).unwrap();
    let (salt, b_pub) = (next(), next());
    let mut rng = rand::rngs::StdRng::seed_from_u64(2);
    let client = userd_client::srp::ClientSession::new(&mut rng, &who("KZ2X"), password.as_bytes());
    let a_pub = hex::encode(client.public_ephemeral());
    let (m1, _) = client.process_challenge(&salt, &b_pub).unwrap();
    format!("{a_pub} {}\r", hex::encode(m1))
}

#[tokio::test]
async fn srp_reaches_the_service_without_the_password_being_sent() {
    let station = running().await;
    let mut telnet = telnet(&station, "HI", true).await;
    telnet.is_told("kz2x\r").await;
    assert_eq!(telnet.says("SRP ").await, "kz2x\r\nSRP ");
    let challenge = telnet.says("\r\n").await;
    telnet.is_told(&srp_answer(&challenge, "hunter2")).await;
    assert_eq!(telnet.says("SRP OK ").await, "\r\nSRP OK ");
    telnet.says("\r\n").await;
    telnet.is_told("73\n").await;
    assert_eq!(telnet.rest().await, "hello KZ2X true\n73\n");
}

#[tokio::test]
async fn a_programs_pseudo_terminal_takes_the_size_the_client_gives() {
    let station = running().await;
    let mut telnet = telnet(&station, "SIZE", false).await;
    telnet.is_told("w1aw\r").await;
    telnet.says("up\r\n").await;
    telnet.client.write_all(&[IAC, WILL, NAWS]).await.unwrap();
    telnet.client.write_all(&[IAC, SB, NAWS, 0, 132, 0, 43, IAC, SE]).await.unwrap();
    assert_eq!(telnet.rest().await, "43 132\r\n");
}

#[tokio::test]
async fn a_program_on_a_pseudo_terminal_reads_one_line_for_each_the_caller_ends() {
    let station = running().await;
    let mut telnet = telnet(&station, "LINES", false).await;
    telnet.is_told("w1aw\r\n").await;
    telnet.says("up\r\n").await;
    telnet.is_told("one\r\ntwo\r\0").await;
    assert_eq!(telnet.rest().await, "one\r\ntwo\r\none, two\r\n");
}

#[tokio::test]
async fn a_data_mark_sent_as_urgent_data_after_an_interrupt_takes_no_typing_with_it() {
    let station = running().await;
    let mut telnet = telnet(&station, "OCTETS", false).await;
    telnet.is_told("w1aw\r\n").await;
    telnet.says("up\n").await;
    telnet.client.write_all(&[b'a', IAC, INTERRUPT_PROCESS, IAC]).await.unwrap();
    let marked = rustix::net::send(&telnet.client, &[DATA_MARK], SendFlags::OOB);
    assert_eq!(marked, Ok(1));
    assert_eq!(telnet.says("03\n").await, "61\n03\n");
    telnet.is_told("b\r\n").await;
    assert_eq!(telnet.rest().await, "62\n0d\n");
}

#[tokio::test]
async fn telling_telnet_to_stop_ends_the_program_it_started_and_the_connection() {
    let station = running().await;
    let mut telnet = telnet(&station, "WAITS", false).await;
    telnet.is_told("w1aw\r").await;
    telnet.says("up\n").await;
    telnet.running.is_told_to_stop();
    assert_eq!(telnet.rest().await, "ended\n");
    assert!(telnet.ended().await.success());
}
