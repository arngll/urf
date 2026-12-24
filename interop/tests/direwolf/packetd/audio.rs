// SPDX-License-Identifier: ISC

use interop::packetd::station;

use crate::packetd::frames::ui;
use crate::packetd::station::{DIREWOLF, PACKETD, Setup};

#[test]
fn packetd_calls_direwolf_each_sends_a_line_and_packetd_hangs_up() {
    let mut pair = Setup::default().over_audio().start();
    let mut call = pair.packetd_calls();
    assert_eq!(call.remote(), station(DIREWOLF));

    pair.within("packetd's line", call.say("hello from packetd"));
    assert_eq!(pair.agw.hear(19), b"hello from packetd\r");
    pair.agw.say(DIREWOLF, PACKETD, b"hello from Direwolf\r");
    let heard = pair.within("Direwolf's line", call.hear());
    assert_eq!(heard.as_deref(), Some(&b"hello from Direwolf\r"[..]), "{}", pair.log());
    pair.within("packetd's disconnect", call.hang_up());
    assert_eq!(pair.agw.notice(), ('d', format!("*** DISCONNECTED From Station {PACKETD}")));
}

#[test]
fn direwolf_calls_packetd_each_sends_a_line_and_direwolf_hangs_up() {
    let mut pair = Setup::default().over_audio().start();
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

#[test]
fn a_ui_frame_from_packetd_reaches_direwolf_with_its_text() {
    let pair = Setup::default().over_audio().start();
    pair.packetd_sends_ui(b"hello from packetd");
    assert_eq!(pair.direwolf_prints("K1URF>DW1LNK:"), "hello from packetd");
}

#[test]
fn a_ui_frame_from_direwolf_reaches_packetd_with_its_text() {
    let mut pair = Setup::default().over_audio().start();
    pair.agw.send_ui(DIREWOLF, PACKETD, b"hello from Direwolf");
    let frames = pair.await_frames("Direwolf's UI frame", |frames| !ui(frames).is_empty());
    assert_eq!(ui(&frames), ["DW1LNK>K1URF pid f0 hello from Direwolf"]);
}
