// SPDX-License-Identifier: ISC

use std::io::{BufRead, Read, Write};

use stationd_session::station_socket::tty::{Tty, Written};
use urf::circuit::Received;
use urf::packetd::handed::Call;
use urf::stationd::lookup::Service;
use urf_term::{Charset, EchoPolicy, Mode};
use userd_client::sessions::Sessions;

fn environment() -> String {
    let mut said = String::new();
    for name in ["URF_REMOTE_USER", "URF_PROTOCOL", "URF_AUTHENTICATED", "URF_CONFIG"] {
        match std::env::var(name) {
            Ok(value) => said.push_str(&format!("{name}={value}\n")),
            Err(_) => said.push_str(&format!("{name} unset\n")),
        }
    }
    said.push_str(&format!("pid {}\n", std::process::id()));
    said
}

fn echo() {
    print!("{}", environment());
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        println!("you said: {line}");
    }
}

async fn echo_on_a_handed_call() {
    let connection = urf::stationd::handed_connection().unwrap();
    let (monitor, _) = tokio::sync::broadcast::channel(1);
    let mut call = Call::answer(connection, monitor).await.unwrap();
    call.circuit.send(environment().replace('\n', "\r").into()).await.unwrap();
    let mut held = Vec::new();
    while let Ok(Received::Data(data)) = call.circuit.recv().await {
        held.extend_from_slice(&data);
        for line in urf::circuit::lines(&mut held, b"\r\n") {
            let said = format!("you said: {}\r", String::from_utf8_lossy(&line));
            call.circuit.send(said.into()).await.unwrap();
        }
    }
}

async fn raw() {
    let mut out = std::io::stdout().lock();
    out.write_all(b"prompt>\n").unwrap();
    out.flush().unwrap();
    let socket = urf::stationd::Socket::inherited().await.unwrap();
    let applied = Tty::new(socket.channel()).set_mode(Mode::Raw, Written(8)).await.unwrap();
    writeln!(out, "offset {}", applied.read).unwrap();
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
    let socket = urf::stationd::Socket::inherited().await.unwrap();
    let mut tty = Tty::new(socket.channel());
    fn code<T>(result: Result<T, urf::stationd::Error>) -> String {
        match result {
            Err(urf::stationd::Error::Status(status)) => format!("{:?}", status.code()),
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
    let socket = urf::stationd::Socket::inherited().await.unwrap();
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
        _ if std::env::var("URF_HANDED").is_ok_and(|handed| handed == "true") => {
            echo_on_a_handed_call().await;
        }
        _ => echo(),
    }
}
