// SPDX-License-Identifier: ISC

use interop::packetd::station;
use urf::packet::link::{Framing, Mode, Modulation};

use crate::packetd::frames::ui;
use crate::packetd::station::{DIREWOLF, PACKETD, Setup};

const AFSK1200_HDLC: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
const AFSK1200_FX25: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Fx25 };
const AFSK1200_IL2P: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
const G3RUH9600_HDLC: Mode = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Hdlc };

fn packetd_calls_and_hangs_up(mode: Mode) -> Vec<String> {
    let mut pair = Setup::default().over_audio(mode).start();
    let mut call = pair.packetd_calls();
    assert_eq!(call.remote(), station(DIREWOLF));

    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.agw.say(DIREWOLF, PACKETD, b"hello from Direwolf\r");
    let heard = pair.within("Direwolf's line", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"hello from Direwolf\r"[..]), "{}", pair.log());
    pair.within("packetd's disconnect", call.hang_up());
    assert_eq!(pair.agw.notice(), ('d', format!("*** DISCONNECTED From Station {PACKETD}")));
    pair.modes()
}

#[test]
fn packetd_calls_direwolf_each_sends_a_line_and_packetd_hangs_up() {
    assert_eq!(
        packetd_calls_and_hangs_up(AFSK1200_HDLC),
        ["received AFSK1200 HDLC", "transmitted AFSK1200 HDLC"]
    );
}

#[test]
fn packetd_calls_direwolf_in_fx25() {
    assert_eq!(
        packetd_calls_and_hangs_up(AFSK1200_FX25),
        ["received AFSK1200 FX25", "transmitted AFSK1200 FX25"]
    );
}

#[test]
fn packetd_calls_direwolf_in_il2p() {
    assert_eq!(
        packetd_calls_and_hangs_up(AFSK1200_IL2P),
        ["received AFSK1200 IL2P", "transmitted AFSK1200 IL2P"]
    );
}

#[test]
fn packetd_calls_direwolf_at_9600_bits_a_second() {
    assert_eq!(
        packetd_calls_and_hangs_up(G3RUH9600_HDLC),
        ["received G3RUH9600 HDLC", "transmitted G3RUH9600 HDLC"]
    );
}

#[test]
fn direwolf_calls_packetd_each_sends_a_line_and_direwolf_hangs_up() {
    let mut pair = Setup::default().over_audio(AFSK1200_HDLC).start();
    let mut call = pair.direwolf_calls();
    assert_eq!(call.remote(), station(DIREWOLF));

    pair.agw.say(DIREWOLF, PACKETD, b"hello from Direwolf\r");
    let heard = pair.within("Direwolf's line", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"hello from Direwolf\r"[..]), "{}", pair.log());
    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.agw.hang_up(DIREWOLF, PACKETD);
    assert_eq!(pair.within("Direwolf's disconnect", call.hear()), None);
    assert_eq!(pair.agw.notice(), ('d', format!("*** DISCONNECTED From Station {PACKETD}")));
}

fn packetd_sends_direwolf_a_ui_frame(mode: Mode) -> String {
    let pair = Setup::default().over_audio(mode).start();
    pair.packetd_sends_ui(b"hello from packetd");
    pair.direwolf_prints("K1URF>DW1LNK:")
}

fn direwolf_sends_packetd_a_ui_frame(mode: Mode) -> Vec<String> {
    let mut pair = Setup::default().over_audio(mode).start();
    pair.agw.send_ui(DIREWOLF, PACKETD, b"hello from Direwolf");
    let frames = pair.await_frames("Direwolf's UI frame", |frames| !ui(frames).is_empty());
    ui(&frames)
}

#[test]
fn a_ui_frame_from_packetd_reaches_direwolf_with_its_text() {
    assert_eq!(packetd_sends_direwolf_a_ui_frame(AFSK1200_HDLC), "hello from packetd");
}

#[test]
fn a_ui_frame_from_direwolf_reaches_packetd_with_its_text() {
    assert_eq!(
        direwolf_sends_packetd_a_ui_frame(AFSK1200_HDLC),
        ["DW1LNK>K1URF pid f0 hello from Direwolf"]
    );
}

#[test]
fn a_ui_frame_from_packetd_reaches_direwolf_in_il2p() {
    assert_eq!(packetd_sends_direwolf_a_ui_frame(AFSK1200_IL2P), "hello from packetd");
}

#[test]
fn a_ui_frame_from_direwolf_reaches_packetd_in_il2p() {
    assert_eq!(
        direwolf_sends_packetd_a_ui_frame(AFSK1200_IL2P),
        ["DW1LNK>K1URF pid f0 hello from Direwolf"]
    );
}

#[test]
fn timberwolf_stops_when_asked_while_packetd_is_attached_and_has_just_transmitted() {
    let pair = Setup::default().over_audio(AFSK1200_HDLC).start();
    pair.packetd_sends_ui(b"hello from packetd");
    pair.direwolf_prints("K1URF>DW1LNK:");
    let printed = pair.stop_timberwolf();
    let last = printed.lines().last().unwrap_or_default();
    assert!(last.ends_with("shutdown complete"), "{printed}");
}
