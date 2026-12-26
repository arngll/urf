// SPDX-License-Identifier: ISC

use std::net::{Ipv4Addr, TcpListener};

use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use internet_utils::handler::Protocol;
use testkit::stationd::{Program, Station};
use urf::station::testing::who;
use urf::stationd::lookup::Service;
use urf_mail::message::Type;
use urf_mail::message::testing::{NOW, new_message};

async fn ftp(station: &Station, passive_ports: &str) -> Program {
    let stanza = format!(
        "ftp {{\n    address \"tcp\" \"127.0.0.1\" 21\n    passive_ports {passive_ports}\n}}\n"
    );
    station.starts(env!("CARGO_BIN_EXE_ftp"), Protocol::Ftp, &stanza).await
}

async fn asked(ftp: &mut Program, command: &str) -> String {
    ftp.is_told(&format!("{command}\r\n")).await;
    ftp.says("\r\n").await
}

async fn log_in(ftp: &mut Program) {
    assert_eq!(ftp.says("\r\n").await, "220 ubb BBS FTP server ready\r\n");
    assert!(asked(ftp, "USER K1ABC").await.starts_with("331 "));
    assert!(asked(ftp, "PASS hunter2").await.starts_with("230 "));
}

async fn passive_port(ftp: &mut Program) -> u16 {
    let reply = asked(ftp, "EPSV").await;
    let (_, rest) = reply.split_once("(|||").unwrap_or_else(|| panic!("no port in {reply:?}"));
    rest.split_once('|').unwrap().0.parse().unwrap()
}

async fn transferred(ftp: &mut Program, command: &str) -> String {
    let port = passive_port(ftp).await;
    let mut data = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
    assert!(asked(ftp, command).await.starts_with("150 "));
    let mut transferred = String::new();
    data.read_to_string(&mut transferred).await.unwrap();
    assert!(ftp.says("\r\n").await.starts_with("226 "));
    transferred
}

async fn station_with_a_bulletin() -> Station {
    let station = Station::running();
    station.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
    let new = new_message(Type::Bulletin, "N7LEM", "WX", "Forecast", NOW);
    station.store.messages.create_message(new, "Sunny").unwrap();
    station
}

const FORECAST: &str = "From: <n7lem@n7lem>\r\n\
                        To: <wx@n7lem>\r\n\
                        Subject: Forecast\r\n\
                        Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
                        Message-ID: <1@n7lem>\r\n\
                        \r\n\
                        Sunny";

#[tokio::test]
async fn ftp_lists_and_retrieves_a_bulletin_over_passive_data_connections() {
    let station = station_with_a_bulletin().await;
    let mut ftp = ftp(&station, "49152 65535").await;
    log_in(&mut ftp).await;
    assert!(asked(&mut ftp, "CWD /WX").await.starts_with("250 "));
    let listed = transferred(&mut ftp, "NLST").await;
    assert_eq!(listed.lines().collect::<Vec<_>>(), ["1_Forecast.txt"]);
    assert_eq!(asked(&mut ftp, "SIZE 1_Forecast.txt").await, "213 125\r\n");
    assert_eq!(FORECAST.len(), 125);
    assert_eq!(transferred(&mut ftp, "RETR 1_Forecast.txt").await, FORECAST);
    assert!(asked(&mut ftp, "QUIT").await.starts_with("221 "));
    assert!(ftp.ended().await.success());
}

fn two_adjacent_free_ports() -> (u16, u16) {
    loop {
        let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let low = first.local_addr().unwrap().port();
        let Some(high) = low.checked_add(1) else { continue };
        if TcpListener::bind((Ipv4Addr::LOCALHOST, high)).is_ok() {
            return (low, high);
        }
    }
}

#[tokio::test]
async fn two_ftp_processes_share_a_range_of_two_passive_ports() {
    let station = station_with_a_bulletin().await;
    let (low, high) = two_adjacent_free_ports();
    let range = format!("{low} {high}");
    let (mut one, mut other) = (ftp(&station, &range).await, ftp(&station, &range).await);
    log_in(&mut one).await;
    log_in(&mut other).await;
    let mut ports = [passive_port(&mut one).await, passive_port(&mut other).await];
    ports.sort_unstable();
    assert_eq!(ports, [low, high]);
}

#[tokio::test]
async fn a_transfer_goes_on_to_its_end_after_the_client_says_quit() {
    let station = station_with_a_bulletin().await;
    let long = "a".repeat(16 << 20);
    let new = new_message(Type::Bulletin, "N7LEM", "WX", "Long", NOW);
    station.store.messages.create_message(new, &long).unwrap();
    let mut ftp = ftp(&station, "49152 65535").await;
    log_in(&mut ftp).await;
    let port = passive_port(&mut ftp).await;
    let mut data = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
    assert!(asked(&mut ftp, "RETR /WX/2_Long.txt").await.starts_with("150 "));
    ftp.is_told("QUIT\r\n").await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut transferred = String::new();
    data.read_to_string(&mut transferred).await.unwrap();
    let (_, body) = transferred.split_once("\r\n\r\n").unwrap();
    assert_eq!(body.len(), long.len());
    assert!(ftp.ended().await.success());
}

#[tokio::test]
async fn ftp_turns_a_client_away_with_421_while_a_service_is_away() {
    for service in [Service::Userd, Service::Messagesd] {
        let station = Station::running().away(service);
        let mut ftp = ftp(&station, "49152 65535").await;
        assert_eq!(ftp.rest().await, "421 Service not available, closing control connection.\r\n");
        assert!(ftp.ended().await.success());
    }
}
