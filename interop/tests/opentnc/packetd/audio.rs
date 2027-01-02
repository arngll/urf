// SPDX-License-Identifier: ISC

use std::time::Duration;

use interop::frames::{rejects, texts, unnumbered};
use interop::packetd::station;
use urf::packet::link::{Framing, Mode, Modulation};

use crate::packetd::station::{OPENTNC, PACKETD, Pair};

const SOON: Duration = Duration::from_secs(60);
const HDLC: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
const FX25: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Fx25 };
const IL2P_WITH_CRC: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2pc };

const HDLC_ONLY: [&str; 2] = ["fx25connection off", "il2p off"];

fn packetd_calls_and_hangs_up(mode: Mode, settings: &[&str]) -> Pair {
    let mut pair = Pair::start(mode, settings);
    let mut call = pair.packetd_calls();
    assert_eq!(call.remote(), station(OPENTNC));

    pair.within("packetd's line", call.say("hello from packetd"));
    pair.console.wait_for("hello from packetd", SOON);
    pair.console.type_line("hello from OpenTNC");
    assert_eq!(pair.within("OpenTNC's line", call.hear_line()), "hello from OpenTNC\r");
    pair.within("packetd's disconnect", call.hang_up());
    pair.console.wait_for("*** DISCONNECTED", SOON);
    pair
}

#[test]
fn packetd_calls_opentnc_with_an_xid_exchange_and_a_sabme_and_hangs_up() {
    let mut pair = packetd_calls_and_hangs_up(HDLC, &HDLC_ONLY);
    let frames = pair.frames();
    assert_eq!(
        unnumbered(&frames),
        [
            "K1URF>OT1NC XID p",
            "OT1NC>K1URF XID f",
            "K1URF>OT1NC SABME p",
            "OT1NC>K1URF UA f",
            "K1URF>OT1NC DISC p",
            "OT1NC>K1URF UA f",
        ]
    );
    assert_eq!(texts(&frames), ["hello from packetd\r", "hello from OpenTNC\r"]);
    assert_eq!(pair.modes(), ["received AFSK1200 HDLC", "transmitted AFSK1200 HDLC"]);
}

#[test]
fn packetd_calls_opentnc_in_fx25_and_only_the_answer_to_its_xid_comes_without() {
    let mut pair = packetd_calls_and_hangs_up(FX25, &["fx25connection on", "il2p off"]);
    assert_eq!(unnumbered(&pair.heard_in(HDLC)), ["OT1NC>K1URF XID f"]);
    assert_eq!(unnumbered(&pair.heard_in(FX25)), ["OT1NC>K1URF UA f", "OT1NC>K1URF UA f"]);
    assert_eq!(texts(&pair.heard_in(FX25)), ["hello from OpenTNC\r"]);
}

#[test]
fn packetd_calls_opentnc_in_il2p_with_crc() {
    let mut pair = packetd_calls_and_hangs_up(IL2P_WITH_CRC, &["il2p on", "il2pcrc on"]);
    assert_eq!(pair.modes(), ["received AFSK1200 IL2PC", "transmitted AFSK1200 IL2PC"]);
}

fn opentnc_calls_and_hangs_up(connect: &str) -> Vec<String> {
    let mut pair = Pair::start(HDLC, &HDLC_ONLY);
    let mut call = pair.opentnc_calls(connect);
    assert_eq!(call.remote(), station(OPENTNC));
    pair.console.wait_for("*** CONNECTED", SOON);

    pair.console.type_line("hello from OpenTNC");
    assert_eq!(pair.within("OpenTNC's line", call.hear_line()), "hello from OpenTNC\r");
    pair.within("packetd's line", call.say("hello from packetd"));
    pair.console.wait_for("hello from packetd", SOON);
    pair.console.leave_converse_mode();
    pair.console.type_line("disconnect");
    assert_eq!(pair.within("OpenTNC's disconnect", call.hear()), None);
    pair.console.wait_for("*** DISCONNECTED", SOON);

    let frames = pair.frames();
    assert_eq!(texts(&frames), ["hello from OpenTNC\r", "hello from packetd\r"]);
    unnumbered(&frames)
}

#[test]
fn opentnc_calls_packetd_with_a_sabm_and_hangs_up() {
    assert_eq!(
        opentnc_calls_and_hangs_up("connect K1URF"),
        ["OT1NC>K1URF SABM p", "K1URF>OT1NC UA f", "OT1NC>K1URF DISC p", "K1URF>OT1NC UA f"]
    );
}

#[test]
fn opentnc_calls_packetd_with_a_sabme_and_hangs_up() {
    assert_eq!(
        opentnc_calls_and_hangs_up("connect K1URF v2.2"),
        [
            "OT1NC>K1URF SABME p",
            "K1URF>OT1NC UA f",
            "OT1NC>K1URF XID p",
            "K1URF>OT1NC XID f",
            "OT1NC>K1URF DISC p",
            "K1URF>OT1NC UA f"
        ]
    );
}

const LINES: usize = 24;

fn line(number: usize) -> String {
    format!("line {number} of a text that loses some of its frames on the way")
}

fn assert_all_are_srej(rejects: &[String]) {
    assert!(!rejects.is_empty(), "no frame was asked for again");
    let others: Vec<&String> = rejects.iter().filter(|r| !r.starts_with("SREJ ")).collect();
    assert!(others.is_empty(), "{others:?}");
}

#[test]
fn opentnc_that_loses_one_frame_in_three_asks_packetd_for_each_with_srej() {
    let mut pair = Pair::start(HDLC, &HDLC_ONLY);
    let call = pair.packetd_calls();
    pair.console.command_while_connected("droprx 3");
    for number in 0..LINES {
        pair.within("packetd's line", call.say(&line(number)));
    }
    for number in 0..LINES {
        pair.console.wait_for(&line(number), SOON);
    }
    assert_all_are_srej(&rejects(&pair.frames(), OPENTNC));
}

#[test]
fn packetd_hears_the_whole_text_when_opentnc_corrupts_one_frame_in_five() {
    let settings = [HDLC_ONLY[0], HDLC_ONLY[1], "maxxframe 7", "paclen 64", "retry 20"];
    let mut pair = Pair::start(HDLC, &settings);
    let mut call = pair.packetd_calls();
    pair.console.command_while_connected("droptx 5");
    let mut sent = String::new();
    for number in 0..LINES {
        pair.console.type_line(&line(number));
        sent += &format!("{}\r", line(number));
    }
    let mut heard = Vec::new();
    while heard.len() < sent.len() {
        heard.extend(pair.within("OpenTNC's text", call.hear()).expect("the call stays up"));
    }
    assert_eq!(String::from_utf8_lossy(&heard), sent);
    let rejects = rejects(&pair.frames(), PACKETD);
    assert!(rejects.iter().any(|reject| reject.starts_with("SREJ ")), "{rejects:?}");
}
