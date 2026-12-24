// SPDX-License-Identifier: ISC

use std::io::{BufRead, Read, Write};

use urf::station::lookup::Service;
use urf::station::tty::Written;
use urf_term::{Charset, EchoPolicy, Mode};
use userd_client::sessions::Sessions;

fn environment() {
    for name in ["URF_REMOTE_USER", "URF_PROTOCOL", "URF_AUTHENTICATED", "URF_CONFIG"] {
        match std::env::var(name) {
            Ok(value) => println!("{name}={value}"),
            Err(_) => println!("{name} unset"),
        }
    }
    println!("pid {}", std::process::id());
}

fn echo() {
    environment();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        println!("you said: {line}");
    }
}

async fn raw() {
    let mut out = std::io::stdout().lock();
    out.write_all(b"prompt>\n").unwrap();
    out.flush().unwrap();
    let socket = urf::station::Socket::inherited().await.unwrap();
    let delivered = socket.tty().set_mode(Mode::Raw, Written(8)).await.unwrap();
    writeln!(out, "offset {}", delivered.0).unwrap();
    out.flush().unwrap();
    let mut read = Vec::new();
    let mut byte = [0];
    while read.last() != Some(&b'\r') && std::io::stdin().read(&mut byte).unwrap() == 1 {
        read.push(byte[0]);
    }
    let hex: Vec<String> = read.iter().map(|b| format!("{b:02x}")).collect();
    writeln!(out, "read {}", hex.join(" ")).unwrap();
    out.flush().unwrap();
}

async fn refused() {
    let socket = urf::station::Socket::inherited().await.unwrap();
    let mut tty = socket.tty();
    fn code<T>(result: Result<T, urf::station::Error>) -> String {
        match result {
            Err(urf::station::Error::Status(status)) => format!("{:?}", status.code()),
            Err(other) => format!("{other}"),
            Ok(_) => "Ok".to_owned(),
        }
    }
    println!("get {}", code(tty.get().await));
    println!("mode {}", code(tty.set_mode(Mode::Raw, Written(0)).await));
    println!("echo {}", code(tty.set_echo(Some(EchoPolicy::Line), Written(0)).await));
    println!("charset {}", code(tty.set_charset(Charset::Utf8, Written(0)).await));
    println!("drain {}", code(tty.drain(Written(0)).await));
}

async fn sessions() {
    let socket = urf::station::Socket::inherited().await.unwrap();
    let userd = socket.lookup().find(Service::Userd).await.unwrap();
    for session in Sessions::at(&userd).list().await.unwrap() {
        let pid = session.pid.unwrap_or_default();
        println!("{} {} {} pid {pid}", session.caller, session.protocol, session.service);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("raw") => raw().await,
        Some("sessions") => sessions().await,
        Some("refused") => refused().await,
        _ => echo(),
    }
}
