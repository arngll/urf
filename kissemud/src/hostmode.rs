// SPDX-License-Identifier: ISC

use protocol::station;

use crate::config::Streams;
use crate::engine;
use crate::monitor;
use crate::tnc::{Action, FrontEnd};

pub(crate) struct Session {}

impl Session {
    pub(crate) fn new(_my_id: station::Id, _streams: Streams) -> Self {
        Self {}
    }
}

impl FrontEnd for Session {
    fn greeting(&self) -> Vec<Action> {
        Vec::new()
    }

    fn process_input(&mut self, _data: &[u8]) -> Vec<Action> {
        Vec::new()
    }

    fn on_incoming(&mut self, _remote: station::Id) -> Option<(u8, Vec<Action>)> {
        None
    }

    fn on_connected(&mut self, _stream: u8) -> Vec<Action> {
        Vec::new()
    }

    fn on_connect_failed(&mut self, _stream: u8, _failure: &engine::Error) -> Vec<Action> {
        Vec::new()
    }

    fn on_data_received(&mut self, _stream: u8, _data: &[u8]) -> Vec<Action> {
        Vec::new()
    }

    fn on_reset(&mut self, _stream: u8) -> Vec<Action> {
        Vec::new()
    }

    fn on_lost(&mut self, _stream: u8) -> Vec<Action> {
        Vec::new()
    }

    fn on_disconnected(&mut self, _stream: u8) -> Vec<Action> {
        Vec::new()
    }

    fn on_monitored(&mut self, _frame: &monitor::Frame) -> Vec<Action> {
        Vec::new()
    }

    fn on_monitor_failed(&mut self, _why: &str) -> Vec<Action> {
        Vec::new()
    }

    fn on_unproto_failed(&mut self, _why: &str) -> Vec<Action> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::tests::{i, id, sabm, ui};
    use crate::path::Path;

    const ESC: u8 = 0x1B;

    fn host_session() -> Session {
        let mut s = Session::new(id("N7LEM"), Streams::new(4).unwrap());
        assert_eq!(s.process_input(b"\x11\x18\x1bJHOST1\r"), []);
        s
    }

    fn command(s: &mut Session, channel: u8, text: &str) -> Vec<Action> {
        let mut frame = vec![channel, 1, (text.len() - 1) as u8];
        frame.extend_from_slice(text.as_bytes());
        s.process_input(&frame)
    }

    fn data(s: &mut Session, channel: u8, data: &[u8]) -> Vec<Action> {
        let mut frame = vec![channel, 0, (data.len() - 1) as u8];
        frame.extend_from_slice(data);
        s.process_input(&frame)
    }

    fn sent(actions: &[Action]) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|a| if let Action::Output(d) = a { Some(d.clone()) } else { None })
            .flatten()
            .collect()
    }

    fn said(s: &mut Session, channel: u8, text: &str) -> Vec<u8> {
        sent(&command(s, channel, text))
    }

    fn reply(channel: u8, code: u8, text: &str) -> Vec<u8> {
        let mut out = vec![channel, code];
        out.extend_from_slice(text.as_bytes());
        out.push(0);
        out
    }

    fn counted(channel: u8, code: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![channel, code, (data.len() - 1) as u8];
        out.extend_from_slice(data);
        out
    }

    #[test]
    #[ignore = "utncemud-2an: the TNC starts in terminal mode and ESC JHOST1 enters host mode"]
    fn terminal_mode_enters_host_mode_on_jhost1_and_leaves_it_on_jhost0() {
        let mut s = Session::new(id("N7LEM"), Streams::new(4).unwrap());
        assert_eq!(s.greeting(), []);
        assert_eq!(s.process_input(b"hello\r"), []);
        assert_eq!(
            s.process_input(&[ESC, b'I', b' ', b'w', b'1', b'a', b'w', b'\r']),
            [Action::AnswerAs(id("W1AW"))]
        );
        assert_eq!(s.process_input(b"\x1bJHOST1\r"), []);
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(said(&mut s, 1, "I"), reply(1, 1, "W1AW"));
        assert_eq!(said(&mut s, 1, "JHOST0"), [1, 0]);
        assert_eq!(s.process_input(&[1, 1, 0, b'G']), []);
        assert_eq!(s.process_input(b"\r\x1bJHOST1\r"), []);
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
    }

    #[test]
    #[ignore = "utncemud-2an: a host that thinks the TNC is in host mode resynchronizes it"]
    fn a_host_that_lost_sync_gets_the_tnc_back() {
        let mut s = Session::new(id("N7LEM"), Streams::new(4).unwrap());
        assert_eq!(s.process_input(&[1, 1, 1]), []);
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(sent(&s.process_input(&[1, 1, 0, 1])), reply(1, 2, "INVALID COMMAND"));
    }

    #[test]
    #[ignore = "utncemud-2an: MYCALL, the version, and commands for what the engine owns"]
    fn host_commands_answer_as_wa8ded_documents() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 0, "I"), reply(0, 1, "N7LEM"));
        assert_eq!(
            command(&mut s, 0, "I w1aw-7"),
            [Action::AnswerAs(id("W1AW-7")), Action::Output(vec![0, 0])]
        );
        assert_eq!(said(&mut s, 3, "I"), reply(3, 1, "W1AW-7"));
        assert_eq!(said(&mut s, 0, "I 1234567890"), reply(0, 2, "INVALID CALLSIGN"));
        assert_eq!(
            said(&mut s, 0, "V"),
            reply(0, 1, concat!("kissemud ", env!("CARGO_PKG_VERSION"), " WA8DED hostmode"))
        );
        for parameter in ["T 30", "F 3", "O 4", "P 64", "W 10", "N 10", "R 0", "X 1", "K 0", "U 0"]
        {
            assert_eq!(said(&mut s, 0, parameter), [0, 0], "{parameter}");
        }
        assert_eq!(said(&mut s, 0, "!"), reply(0, 2, "INVALID COMMAND"));
        assert_eq!(said(&mut s, 9, "G"), reply(9, 2, "INVALID CHANNEL NUMBER"));
        assert_eq!(said(&mut s, 5, "L"), reply(5, 2, "INVALID CHANNEL NUMBER"));
    }

    #[test]
    #[ignore = "utncemud-2an: a call is placed on a channel and its progress is polled as status"]
    fn a_call_is_placed_on_a_channel_and_reported_as_status() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 1, "C"), reply(1, 1, "CHANNEL NOT CONNECTED"));
        assert_eq!(
            command(&mut s, 1, "C w1aw via relay"),
            [
                Action::Output(vec![1, 0]),
                Action::Connect {
                    stream: 0,
                    path: Path { dst: id("W1AW"), via: vec![id("RELAY")] },
                    user: id("N7LEM")
                },
            ]
        );
        assert_eq!(said(&mut s, 1, "C KZ2X"), reply(1, 2, "CHANNEL ALREADY CONNECTED"));
        assert_eq!(said(&mut s, 2, "C 1234567890"), reply(2, 2, "INVALID CALLSIGN"));
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "0 0 0 0 0 1"));
        assert_eq!(s.on_connected(0), []);
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "1 0 0 0 0 4"));
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) CONNECTED to W1AW"));
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(said(&mut s, 1, "C"), reply(1, 1, "W1AW"));

        assert_eq!(
            command(&mut s, 1, "D"),
            [Action::Output(vec![1, 0]), Action::Disconnect { stream: 0 }]
        );
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) DISCONNECTED fm W1AW"));
        assert_eq!(said(&mut s, 1, "D"), reply(1, 2, "CHANNEL NOT CONNECTED"));

        command(&mut s, 2, "C W1AW");
        let timeout = engine::Error::Failed("FAILURE_REASON_TIMEOUT".into());
        assert_eq!(s.on_connect_failed(1, &timeout), []);
        assert_eq!(said(&mut s, 2, "G"), reply(2, 3, "(2) LINK FAILURE with W1AW"));
        command(&mut s, 2, "C W1AW");
        let busy = engine::Error::Busy("FAILURE_REASON_REFUSED".into());
        s.on_connect_failed(1, &busy);
        assert_eq!(said(&mut s, 2, "G"), reply(2, 3, "(2) BUSY fm W1AW"));

        command(&mut s, 3, "C W1AW");
        command(&mut s, 3, "D");
        assert_eq!(s.on_connected(2), [Action::Disconnect { stream: 2 }]);
    }

    #[test]
    #[ignore = "utncemud-2an: data goes both ways on a connected channel, 256 bytes a frame"]
    fn data_goes_both_ways_on_a_connected_channel() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        let (stream, actions) = s.on_incoming(id("KZ2X")).unwrap();
        assert_eq!((stream, actions), (0, vec![]));
        assert_eq!(s.on_data_received(0, b"hello\r"), []);
        let long = [b'x'; 300];
        s.on_data_received(0, &long);
        assert_eq!(said(&mut s, 1, "L"), reply(1, 1, "1 3 0 0 0 4"));
        assert_eq!(said(&mut s, 1, "G0"), counted(1, 7, b"hello\r"));
        assert_eq!(said(&mut s, 1, "G1"), reply(1, 3, "(1) CONNECTED to KZ2X"));
        assert_eq!(said(&mut s, 1, "G1"), [1, 0]);
        assert_eq!(said(&mut s, 1, "G"), counted(1, 7, &long[..256]));
        assert_eq!(said(&mut s, 1, "G"), counted(1, 7, &long[256..]));
        assert_eq!(said(&mut s, 1, "G"), [1, 0]);
        assert_eq!(
            data(&mut s, 1, b"hi\r"),
            [Action::Output(vec![1, 0]), Action::SendData { stream: 0, data: b"hi\r".to_vec() }]
        );
        assert_eq!(sent(&data(&mut s, 2, b"hi\r")), reply(2, 2, "CHANNEL NOT CONNECTED"));

        s.on_reset(0);
        s.on_lost(0);
        s.on_disconnected(0);
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) LINK RESET fm KZ2X"));
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) DATA LOST fm KZ2X"));
        assert_eq!(said(&mut s, 1, "G"), reply(1, 3, "(1) DISCONNECTED fm KZ2X"));
    }

    #[test]
    #[ignore = "utncemud-2an: Y says how many channels take calls, and channel 255 polls them all"]
    fn y_limits_the_channels_that_take_calls_and_255_polls_every_channel() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 0, "Y"), reply(0, 1, "4"));
        assert_eq!(said(&mut s, 0, "Y 1"), [0, 0]);
        assert_eq!(said(&mut s, 0, "Y 5"), reply(0, 2, "INVALID VALUE"));
        assert_eq!(s.on_incoming(id("KZ2X")).map(|(stream, _)| stream), Some(0));
        assert_eq!(s.on_incoming(id("W1AW")), None);
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 2, 0]);
        command(&mut s, 3, "C W1AW");
        s.on_connected(2);
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 2, 4, 0]);
        said(&mut s, 1, "G");
        said(&mut s, 3, "G");
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 0]);
    }

    #[test]
    #[ignore = "utncemud-2an: channel 0 sends UI frames to the UNPROTO path and polls the monitor"]
    fn channel_0_sends_unproto_and_polls_the_monitor() {
        let mut s = host_session();
        assert_eq!(said(&mut s, 0, "C"), reply(0, 1, "CQ"));
        assert_eq!(said(&mut s, 0, "C cq via wide1-1"), [0, 0]);
        assert_eq!(said(&mut s, 0, "C"), reply(0, 1, "CQ VIA WIDE1-1"));
        assert_eq!(
            data(&mut s, 0, b"hello\r"),
            [
                Action::Output(vec![0, 0]),
                Action::Unproto {
                    src: id("N7LEM"),
                    path: Path { dst: id("CQ"), via: vec![id("WIDE1-1")] },
                    data: b"hello\r".to_vec()
                },
            ]
        );

        let heard = |raw: Vec<u8>| monitor::Frame::decode(&raw).unwrap();
        let aprs = heard(ui("W1AW", "APRS", &[("RELAY", true), ("WIDE2-1", false)], b"hi\r"));
        let info = heard(i("KZ2X", "W1AW", 2, 5, b"good morning"));
        let sabm = heard(sabm("KZ2X", "W1AW"));
        assert_eq!(said(&mut s, 0, "M"), reply(0, 1, "N"));
        assert_eq!(s.on_monitored(&aprs), []);
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);
        assert_eq!(
            command(&mut s, 0, "M IUSC"),
            [Action::Monitor(true), Action::Output(vec![0, 0])]
        );
        assert_eq!(said(&mut s, 0, "M"), reply(0, 1, "IUSC"));
        s.on_monitored(&aprs);
        s.on_monitored(&info);
        s.on_monitored(&sabm);
        assert_eq!(said(&mut s, 0, "L"), reply(0, 1, "0 3"));
        assert_eq!(said(&mut s, 255, "G"), [255, 1, 1, 0]);
        assert_eq!(
            said(&mut s, 0, "G"),
            reply(0, 5, "fm W1AW to APRS via RELAY* WIDE2-1 ctl UI pid F0")
        );
        assert_eq!(said(&mut s, 0, "G"), counted(0, 6, b"hi\r"));
        assert_eq!(said(&mut s, 0, "G"), reply(0, 5, "fm KZ2X to W1AW ctl I25 pid F0"));
        assert_eq!(said(&mut s, 0, "G"), counted(0, 6, b"good morning"));
        assert_eq!(said(&mut s, 0, "G"), reply(0, 4, "fm KZ2X to W1AW ctl SABM"));
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);

        assert_eq!(said(&mut s, 0, "M U"), [0, 0]);
        s.on_monitored(&info);
        s.on_monitored(&sabm);
        s.on_monitored(&aprs);
        assert_eq!(
            said(&mut s, 0, "G"),
            reply(0, 5, "fm W1AW to APRS via RELAY* WIDE2-1 ctl UI pid F0")
        );
        said(&mut s, 0, "G");
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);
        assert_eq!(command(&mut s, 0, "M N"), [Action::Monitor(false), Action::Output(vec![0, 0])]);
        s.on_monitored(&aprs);
        assert_eq!(said(&mut s, 0, "G"), [0, 0]);
    }
}
