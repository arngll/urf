// SPDX-License-Identifier: ISC

use std::sync::Arc;

use crossbeam_channel::{Receiver, TryRecvError};
use urf::ax25::codec::{Frame, Unnumbered};
use urf::station::testing::id;
use urf_protocol::ax25::Poll;

use crate::switch::Owner;
use crate::{PortSetup, config, modem_adapter, port, switch, switch_over};

const CONFIG: &str = r#"
control {
    address unix "/run/packetd-control/control.sock"
}
modem "tw" {
    address url "http://127.0.0.1:50051"
}
port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;

struct Started {
    switch: switch::Handle,
    commands: Receiver<switch::Command>,
    sent: Receiver<port::Leaving>,
    users: Receiver<switch::UserLink>,
}

fn started_with(rose: &str, digipeat: config::Digipeat) -> Started {
    let config = config::Config::parse(&format!("{CONFIG}{rose}")).expect("a configuration");
    let (sending, sent) = crossbeam_channel::unbounded();
    let mac = port::Mac::for_tests("vhf", id("NJ7P"), sending).with_digipeating(digipeat);
    if config.rose.is_some() {
        mac.also_runs(Owner::Rose);
    }
    let port = PortSetup {
        name: port::name("vhf"),
        id: port::num(1),
        mac: Arc::new(mac),
        rx: sent.clone(),
        handle: modem_adapter::PortHandle {
            rx: crossbeam_channel::never(),
            tx: tokio::sync::mpsc::channel(1).0,
            channel_rx: crossbeam_channel::never(),
            modes_rx: crossbeam_channel::never(),
            modem_up: tokio::sync::watch::channel(true).1,
        },
    };
    let (users_tx, users) = crossbeam_channel::bounded(1);
    let rose = config.rose.as_ref().map(|_| (Owner::Rose, crossbeam_channel::bounded(1).0));
    let taps = switch::Taps(rose.into_iter().collect());
    let (switch, commands) = switch_over(&config, &[port], taps, users_tx);
    switch.start_ports();
    Started { switch, commands, sent, users }
}

fn a_users_sabm() -> Frame {
    Frame::command_u(id("VE7APU"), id("W1AW"), Unnumbered::Sabm, Poll::Poll)
        .with_digipeaters(&["NJ7P", "3020", "617385"].map(id))
}

fn answers_the_user(rose: &str) {
    let Started { switch, commands, sent, users } = started_with(rose, config::Digipeat::On);
    switch.route_frame(port::num(1), &a_users_sabm().encode());
    let asked = users.try_recv().expect("the user's link goes to ROSE");
    let own = "3100555001".parse::<urf::rose::Address>().unwrap();
    let called = "3020617385".parse::<urf::rose::Address>().unwrap();
    assert_eq!(asked.access.address(own), called);
    assert!(matches!(commands.try_recv(), Ok(switch::Command::NewLink(_))));
    assert!(sent.try_recv().is_err(), "the frame is not repeated");
}

#[test]
fn a_rose_switch_answers_a_users_request_through_its_callsign() {
    answers_the_user("rose {\n}\n");
}

#[test]
fn a_rose_switch_with_user_access_true_answers_a_users_request_through_its_callsign() {
    answers_the_user("rose {\n    user-access #true\n}\n");
}

#[test]
fn a_rose_switch_with_user_access_false_repeats_a_users_request_and_does_not_answer_it() {
    let Started { switch, commands, sent, users } =
        started_with("rose {\n    user-access #false\n}\n", config::Digipeat::On);
    switch.route_frame(port::num(1), &a_users_sabm().encode());

    let mut repeated = a_users_sabm();
    repeated.along(&[(id("NJ7P"), true), (id("3020"), false), (id("617385"), false)]);
    let frame = sent.try_recv().expect("the frame, repeated").frame;
    assert_eq!(Frame::parse(&frame).unwrap(), repeated);
    assert!(sent.try_recv().is_err(), "and nothing more");
    assert_eq!(users.try_recv().err(), Some(TryRecvError::Disconnected));
    assert!(commands.try_recv().is_err(), "no link");
}

#[test]
fn a_port_that_does_not_digipeat_sends_nothing_for_a_users_request_with_user_access_false() {
    let Started { switch, commands, sent, users } =
        started_with("rose {\n    user-access #false\n}\n", config::Digipeat::Off);
    switch.route_frame(port::num(1), &a_users_sabm().encode());

    assert!(sent.try_recv().is_err(), "nothing sent");
    assert_eq!(users.try_recv().err(), Some(TryRecvError::Disconnected));
    assert!(commands.try_recv().is_err(), "no link");
}

#[test]
fn the_configuration_does_not_check_while_a_ports_counter_file_is_missing_or_holds_no_counter() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("vhf.counter");
    let secured = CONFIG.replace(
        "framing \"HDLC\"",
        &format!(
            "framing \"HDLC\"\n    arngll {{\n        security {{\n            counter-file {:?}\n        }}\n    }}",
            file.display().to_string()
        ),
    );
    let config = config::Config::parse(&secured).expect("a configuration");
    let refusal = || crate::counters_kept(&config).unwrap_err().to_string();

    assert_eq!(
        refusal(),
        format!(
            "port vhf: {}: the frame counter's file is missing; change the port's keys if they \
             were ever used, and then begin the file with 0",
            file.display()
        )
    );
    std::fs::write(&file, "none\n").unwrap();
    assert_eq!(
        refusal(),
        format!("port vhf: {}: not a frame counter: invalid digit found in string", file.display())
    );
    std::fs::write(&file, "0\n").unwrap();
    assert!(crate::counters_kept(&config).is_ok());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "0\n", "checking reserves nothing");
}
