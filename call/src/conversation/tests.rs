// SPDX-License-Identifier: ISC

use crossterm::event::KeyEvent;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Size;
use urf::transport::Protocol;
use urf::yapp::packet::{Modified, Name};

use super::*;
use crate::circuit::Counts;
use crate::screen;

const WIDTH: u16 = 76;
const HEIGHT: u16 = 8;
const STATUS: usize = 6;

fn n7lem_3() -> Called {
    let port = Some("vhf".parse().unwrap());
    Called::Ax25 { port, dst: "N7LEM-3".parse().unwrap(), via: Vec::new() }
}

struct Desk {
    conversation: Conversation,
    now: Instant,
}

impl Desk {
    fn calling(called: Called) -> Self {
        let page = screen::page(Size::new(WIDTH, HEIGHT));
        Self { conversation: Conversation::new(called, page), now: Instant::now() }
    }

    fn connected() -> Self {
        let mut desk = Self::calling(n7lem_3());
        assert_eq!(desk.connects(), []);
        desk
    }

    fn connects(&mut self) -> Vec<Act> {
        let port = "vhf".parse().unwrap();
        self.call(circuit::Event::Connected { port, over: Protocol::Ax25 })
    }

    fn call(&mut self, event: circuit::Event) -> Vec<Act> {
        self.conversation.take(Event::Call { event }, self.now)
    }

    fn hears(&mut self, octets: &'static [u8]) -> Vec<Act> {
        self.call(circuit::Event::Text { octets: Bytes::from_static(octets) })
    }

    fn counts(&mut self, sent: u64, received: u64, resent: u64) -> Vec<Act> {
        self.call(circuit::Event::Counted { counts: Counts { sent, received, resent } })
    }

    fn ends(&mut self, normal: bool, why: &str) -> Vec<Act> {
        self.call(circuit::Event::Ended { normal, why: why.to_owned() })
    }

    fn file(&mut self, came: Came) -> Vec<Act> {
        self.conversation.take(Event::File { came }, self.now)
    }

    fn press(&mut self, code: KeyCode) -> Vec<Act> {
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        self.conversation.take(Event::Key { key }, self.now)
    }

    fn control_c(&mut self) -> Vec<Act> {
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        self.conversation.take(Event::Key { key }, self.now)
    }

    fn types(&mut self, text: &str) {
        for ch in text.chars() {
            assert_eq!(self.press(KeyCode::Char(ch)), []);
        }
    }

    fn enters(&mut self, line: &str) -> Vec<Act> {
        self.types(line);
        self.press(KeyCode::Enter)
    }

    fn drawn(&self) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
        terminal.draw(|frame| screen::draw(frame, &self.conversation, self.now)).unwrap();
        terminal
    }

    fn screen(&self) -> Vec<String> {
        let terminal = self.drawn();
        let rows = terminal.backend().buffer().content().chunks(WIDTH.into());
        rows.map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    #[track_caller]
    fn shows(&self, expected: [&str; HEIGHT as usize]) {
        assert_eq!(self.screen(), expected);
    }
}

fn sends(octets: &'static [u8]) -> Act {
    Act::Send { octets: Bytes::from_static(octets) }
}

#[test]
fn a_call_is_shown_above_and_the_line_being_typed_below() {
    let mut desk = Desk::connected();
    desk.hears(b"N7LEM BBS.  Type ? for help.\rN7LEM>");
    assert_eq!(desk.enters("lm"), [sends(b"lm\r")]);
    desk.hears(b"No new messages.\rN7LEM>");
    desk.types("read 1182");
    desk.now += Duration::from_secs(252);
    desk.counts(212, 3480, 2);
    desk.shows([
        " *** Connected to N7LEM-3 on vhf over AX.25.",
        " N7LEM BBS.  Type ? for help.",
        " N7LEM>",
        " > lm",
        " No new messages.",
        " N7LEM>",
        "─ N7LEM-3 on vhf ─ connected 4:12 ─ sent 212, received 3,480 ─ 2 resent ────",
        " read 1182",
    ]);
    desk.drawn().backend_mut().assert_cursor_position((10, 7));
}

#[test]
fn a_station_that_is_being_called_is_shown_and_lines_wait_until_it_answers() {
    let mut desk = Desk::calling(n7lem_3());
    assert_eq!(desk.enters("KZ2X"), []);
    desk.shows([
        " *** Calling N7LEM-3 on port vhf.",
        "",
        "",
        "",
        "",
        "",
        "─ N7LEM-3 on vhf ─ calling ─ 1 line waiting ────────────────────────────────",
        "",
    ]);
    assert_eq!(desk.connects(), [sends(b"KZ2X\r")]);
    desk.shows([
        " *** Calling N7LEM-3 on port vhf.",
        " *** Connected to N7LEM-3 on vhf over AX.25.",
        " > KZ2X",
        "",
        "",
        "",
        "─ N7LEM-3 on vhf ─ connected 0:00 ─ 0 resent ─ 1 line waiting ──────────────",
        "",
    ]);
}

#[test]
fn a_netrom_call_shows_its_port_once_it_has_one_and_when_it_moves_to_another() {
    let mut desk = Desk::calling(Called::Netrom { dst: "LEMCHT".parse().unwrap() });
    assert_eq!(
        desk.screen()[STATUS],
        "─ LEMCHT ─ calling ─────────────────────────────────────────────────────────"
    );
    let port = "vhf".parse().unwrap();
    desk.call(circuit::Event::Connected { port, over: Protocol::Netrom });
    desk.call(circuit::Event::Through { port: "udp0".parse().unwrap() });
    desk.shows([
        " *** Calling LEMCHT.",
        " *** Connected to LEMCHT on vhf over NET/ROM.",
        "",
        "",
        "",
        "",
        "─ LEMCHT on udp0 ─ connected 0:00 ─ sent 0, received 0 ─ 0 resent ──────────",
        "",
    ]);
}

#[test]
fn a_rose_call_shows_the_address_and_the_station_called() {
    let called = Some("KZ2X-3".parse().unwrap());
    let desk = Desk::calling(Called::Rose { dst: "3100617401".parse().unwrap(), called });
    desk.shows([
        " *** Calling KZ2X-3 at 3100617401.",
        "",
        "",
        "",
        "",
        "",
        "─ KZ2X-3 at 3100617401 ─ calling ───────────────────────────────────────────",
        "",
    ]);
}

#[test]
fn lines_that_were_typed_and_not_yet_sent_are_counted() {
    let mut desk = Desk::connected();
    desk.enters("read 1182");
    desk.enters("read 1183");
    let waiting = "─ N7LEM-3 on vhf ─ connected 0:00 ─ 0 resent ─ 2 lines waiting ─────────────";
    assert_eq!(desk.screen()[STATUS], waiting);
    desk.counts(10, 0, 0);
    let waiting = "─ N7LEM-3 on vhf ─ connected 0:00 ─ 0 resent ─ 1 line waiting ──────────────";
    assert_eq!(desk.screen()[STATUS], waiting);
    desk.counts(20, 0, 0);
    let sent = "─ N7LEM-3 on vhf ─ connected 0:00 ─ sent 20, received 0 ─ 0 resent ─────────";
    assert_eq!(desk.screen()[STATUS], sent);
}

#[test]
fn earlier_text_stays_on_the_screen_while_more_arrives_below() {
    let mut desk = Desk::connected();
    desk.hears(b"1\r2\r3\r4\r5\r6\r7\r8\r");
    desk.press(KeyCode::PageUp);
    desk.hears(b"9\r");
    desk.shows([
        " *** Calling N7LEM-3 on port vhf.",
        " *** Connected to N7LEM-3 on vhf over AX.25.",
        " 1",
        " 2",
        " 3",
        " 4",
        "─ N7LEM-3 on vhf ─ connected 0:00 ─ 0 resent ─ more below ──────────────────",
        "",
    ]);
    desk.press(KeyCode::PageDown);
    desk.shows([
        " 4",
        " 5",
        " 6",
        " 7",
        " 8",
        " 9",
        "─ N7LEM-3 on vhf ─ connected 0:00 ─ sent 0, received 0 ─ 0 resent ──────────",
        "",
    ]);
}

#[test]
fn a_reset_is_reported_where_it_happened() {
    let mut desk = Desk::connected();
    desk.hears(b"Subject: the n");
    let text = "*** Reset (frame reject); text may be missing.".to_owned();
    desk.call(circuit::Event::Notice { text });
    desk.hears(b"et on Sunday\r");
    desk.shows([
        " *** Calling N7LEM-3 on port vhf.",
        " *** Connected to N7LEM-3 on vhf over AX.25.",
        " Subject: the n",
        " *** Reset (frame reject); text may be missing.",
        " et on Sunday",
        "",
        "─ N7LEM-3 on vhf ─ connected 0:00 ─ sent 0, received 0 ─ 0 resent ──────────",
        "",
    ]);
}

#[test]
fn the_far_end_cannot_move_the_cursor_and_its_line_drawing_is_shown() {
    let mut desk = Desk::connected();
    desk.hears(b"\x1b[2J\x07\xda\xc4\xbf\rGr\xc3");
    desk.hears(b"\xbc\xc3\x9fe");
    assert_eq!(desk.screen()[2..4], [" [2J┌─┐", " Grüße"]);
}

#[test]
fn a_line_longer_than_the_screen_goes_on_below_and_the_end_of_a_long_input_is_shown() {
    let mut desk = Desk::connected();
    desk.hears(
        b"0123456789012345678901234567890123456789012345678901234567890123456789012345678\r",
    );
    desk.types("0123456789012345678901234567890123456789012345678901234567890123456789012345678");
    assert_eq!(
        desk.screen()[2..4],
        [" 012345678901234567890123456789012345678901234567890123456789012345678901234", " 5678",]
    );
    assert_eq!(
        desk.screen()[7],
        " 56789012345678901234567890123456789012345678901234567890123456789012345678"
    );
    desk.drawn().backend_mut().assert_cursor_position((75, 7));
}

#[test]
fn the_reason_a_call_ended_is_shown_and_the_station_can_be_called_again() {
    let mut desk = Desk::connected();
    desk.counts(6, 120, 0);
    assert_eq!(desk.ends(true, "disconnected"), []);
    assert!(desk.conversation.ended_normally());
    assert_eq!(desk.enters("lm"), []);
    desk.shows([
        " *** Calling N7LEM-3 on port vhf.",
        " *** Connected to N7LEM-3 on vhf over AX.25.",
        " *** The call ended: disconnected.",
        " *** ~r calls again, and ~. leaves.",
        " *** There is no call.  ~r calls again.",
        "",
        "─ N7LEM-3 on vhf ─ call ended ─ sent 6, received 120 ─ 0 resent ────────────",
        "",
    ]);
    assert_eq!(desk.enters("~r"), [Act::CallAgain]);
    assert_eq!(
        desk.screen()[STATUS],
        "─ N7LEM-3 on vhf ─ calling ─────────────────────────────────────────────────"
    );
    assert_eq!(desk.connects(), []);
    assert_eq!(desk.enters("~r"), []);
    assert_eq!(desk.screen()[5], " *** The call has not ended.");
}

#[test]
fn a_call_that_is_not_answered_or_is_lost_did_not_end_normally() {
    let mut desk = Desk::calling(n7lem_3());
    desk.enters("KZ2X");
    desk.call(circuit::Event::NotConnected { why: "timed out".to_owned() });
    assert!(!desk.conversation.ended_normally());
    desk.shows([
        " *** Calling N7LEM-3 on port vhf.",
        " *** Not connected: timed out.",
        " *** Not sent: KZ2X",
        " *** ~r calls again, and ~. leaves.",
        "",
        "",
        "─ N7LEM-3 on vhf ─ not connected ─ sent 0, received 0 ─ 0 resent ───────────",
        "",
    ]);

    let mut desk = Desk::connected();
    desk.ends(false, "timed out");
    assert!(!desk.conversation.ended_normally());
}

#[test]
fn a_tilde_and_a_dot_end_the_call_and_typed_again_leave() {
    let mut desk = Desk::connected();
    assert_eq!(desk.enters("~."), [Act::End]);
    let ending = "─ N7LEM-3 on vhf ─ ending ─ sent 0, received 0 ─ 0 resent ──────────────────";
    assert_eq!(desk.screen()[STATUS], ending);
    assert_eq!(desk.enters("~."), [Act::Leave]);

    let mut desk = Desk::connected();
    desk.ends(true, "disconnected");
    assert_eq!(desk.enters("~."), [Act::Leave]);
    assert_eq!(Desk::calling(n7lem_3()).enters("~."), [Act::Leave]);
}

#[test]
fn control_c_clears_the_line_and_ends_the_call_when_there_is_none() {
    let mut desk = Desk::connected();
    desk.types("read 1182");
    assert_eq!(desk.control_c(), []);
    assert_eq!(desk.screen()[7], "");
    assert_eq!(desk.control_c(), [Act::End]);
}

#[test]
fn a_line_that_begins_with_a_tilde_is_sent_when_it_is_doubled_and_is_a_command_otherwise() {
    let mut desk = Desk::connected();
    assert_eq!(desk.enters("~~."), [sends(b"~.\r")]);
    assert_eq!(desk.enters("~x"), []);
    let shown = [" > ~.", " *** ~x is not a command; ~? lists them."];
    assert_eq!(desk.screen()[2..4], shown);
    assert_eq!(desk.enters("~z"), [Act::Suspend]);
}

#[test]
fn the_commands_are_listed() {
    let mut desk = Desk::connected();
    assert_eq!(desk.enters("~?"), []);
    desk.shows([
        " *** ~c         closes that file",
        " *** ~u FILE    sends a file of text, line by line",
        " *** ~yu FILE   sends a file with YAPP",
        " *** ~yd [NAME] receives a file with YAPP",
        " *** ~s         stops a file that is being sent or received",
        " *** ~z         suspends the program",
        "─ N7LEM-3 on vhf ─ connected 0:00 ─ sent 0, received 0 ─ 0 resent ──────────",
        "",
    ]);
}

fn logs(octets: &'static [u8]) -> Act {
    Act::File(FileAct::Log(LogAct::Write { octets: Bytes::from_static(octets) }))
}

#[test]
fn the_file_of_the_conversation_holds_the_octets_received_and_the_lines_sent() {
    let mut desk = Desk::connected();
    let path = || PathBuf::from("net.log");
    assert_eq!(desk.enters("~o net.log"), [Act::File(FileAct::Log(LogAct::Open { path: path() }))]);
    assert_eq!(desk.hears(b"before\r"), []);
    desk.file(Came::Logging { path: path() });
    assert_eq!(desk.hears(b"\x07N7LEM>"), [logs(b"\x07N7LEM>")]);
    assert_eq!(desk.enters("lm"), [logs(b"lm\r"), sends(b"lm\r")]);
    assert_eq!(desk.enters("~c"), [Act::File(FileAct::Log(LogAct::Close))]);
    assert_eq!(desk.hears(b"after\r"), []);
    assert_eq!(
        desk.screen()[..STATUS],
        [
            " before",
            " *** The conversation is written to net.log from here on.",
            " N7LEM>",
            " > lm",
            " *** The file is closed.",
            " after",
        ]
    );
}

fn reads_text() -> Act {
    Act::File(FileAct::ReadText)
}

fn text(octets: &'static [u8]) -> Came {
    Came::Text { octets: Bytes::from_static(octets) }
}

#[test]
fn a_file_of_text_is_sent_line_by_line_and_a_line_typed_meanwhile_follows_it() {
    let mut desk = Desk::connected();
    let path = || PathBuf::from("files/README");
    assert_eq!(desk.enters("~u files/README"), [Act::File(FileAct::OpenText { path: path() })]);
    assert_eq!(desk.file(Came::TextOpened { path: path() }), [reads_text()]);
    assert_eq!(desk.enters("/ex"), []);
    let acts = desk.file(text(b"one\r\ntwo\nthr"));
    assert_eq!(acts, [sends(b"one\r"), sends(b"two\r"), reads_text()]);
    let status = "─ N7LEM-3 on vhf ─ connected 0:00 ─ README: 2 lines ─ 3 lines waiting ──────";
    assert_eq!(desk.screen()[STATUS], status);
    assert_eq!(desk.file(text(b"ee")), [reads_text()]);
    assert_eq!(desk.file(Came::EndOfText), [sends(b"three\r"), sends(b"/ex\r")]);
    assert_eq!(
        desk.screen()[..STATUS],
        [
            " *** Connected to N7LEM-3 on vhf over AX.25.",
            " > one",
            " > two",
            " > three",
            " *** README was sent: 3 lines.",
            " > /ex",
        ]
    );
}

#[test]
fn a_file_of_text_is_read_no_further_than_the_call_can_send() {
    let mut desk = Desk::connected();
    desk.file(Came::TextOpened { path: PathBuf::from("README") });
    let octets = Bytes::from([[b'a'; 2047].as_slice(), b"\n"].concat());
    let line = Bytes::from([[b'a'; 2047].as_slice(), b"\r"].concat());
    assert_eq!(desk.file(Came::Text { octets }), [Act::Send { octets: line }]);
    assert_eq!(desk.counts(0, 0, 0), []);
    assert_eq!(desk.counts(1, 0, 0), [reads_text()]);
}

#[test]
fn a_file_of_text_can_be_stopped() {
    let mut desk = Desk::connected();
    desk.file(Came::TextOpened { path: PathBuf::from("README") });
    desk.file(text(b"one\n"));
    assert_eq!(desk.enters("~s"), []);
    assert_eq!(desk.screen()[3], " *** README was stopped after 1 line.");
    assert_eq!(desk.enters("~s"), []);
    assert_eq!(desk.screen()[4], " *** No file is being sent or received.");
}

#[test]
fn a_file_that_cannot_be_read_is_reported() {
    let mut desk = Desk::connected();
    desk.enters("~yu A.ZIP");
    desk.file(Came::Unusable { why: "there is no A.ZIP".to_owned() });
    assert_eq!(desk.screen()[2], " *** there is no A.ZIP.");
}

fn a_zip() -> Header {
    let modified = Some(Modified { date: 0x1AC2, time: 0x6B2F });
    Header { name: Name::new(b"A.ZIP").unwrap(), size: 5, modified }
}

fn reads(from: u64) -> Act {
    Act::File(FileAct::Read { from, most: BlockLength::MOST })
}

fn creates(path: &str) -> Act {
    Act::File(FileAct::Create { path: PathBuf::from(path) })
}

fn writes(octets: &'static [u8]) -> Act {
    Act::File(FileAct::Write { block: block(octets) })
}

fn yapp(event: FileEvent) -> Came {
    Came::Yapp { event }
}

fn block(octets: &'static [u8]) -> Block {
    Block::new(Bytes::from_static(octets)).unwrap()
}

#[test]
fn a_file_is_sent_with_yapp_and_lines_typed_meanwhile_are_sent_after_it() {
    let mut desk = Desk::connected();
    let path = PathBuf::from("files/A.ZIP");
    assert_eq!(desk.enters("~yu files/A.ZIP"), [Act::File(FileAct::OpenForYapp { path })]);
    assert_eq!(desk.file(Came::YappOpened { header: a_zip() }), [sends(b"\x05\x01")]);
    assert_eq!(desk.hears(b"\x06\x01"), [sends(b"\x01\x11A.ZIP\x005\x001AC26B2F\x00")]);
    assert_eq!(desk.hears(b"\x06\x02"), [reads(0)]);
    let acts = desk.file(yapp(FileEvent::Block { block: block(b"abcde") }));
    assert_eq!(acts, [sends(b"\x02\x05abcde"), reads(5)]);
    assert_eq!(desk.enters("lm"), []);
    desk.now += Duration::from_secs(1);
    desk.counts(28, 4, 0);
    let status = "─ N7LEM-3 on vhf ─ connected 0:01 ─ A.ZIP: 5 of 5, 5 a second ──────────────";
    assert_eq!(desk.screen()[STATUS], status);
    assert_eq!(desk.file(yapp(FileEvent::EndOfFile)), [sends(b"\x03\x01")]);
    assert_eq!(desk.hears(b"\x10\x05hello"), []);
    assert_eq!(desk.hears(b"\x06\x03"), [sends(b"\x04\x01")]);
    assert_eq!(desk.hears(b"\x06\x04N7LEM>"), [sends(b"lm\r")]);
    assert_eq!(
        desk.screen()[..STATUS],
        [
            " *** Calling N7LEM-3 on port vhf.",
            " *** Connected to N7LEM-3 on vhf over AX.25.",
            " *** The far end says: hello",
            " *** A.ZIP was sent.",
            " N7LEM>",
            " > lm",
        ]
    );
}

#[test]
fn a_file_is_received_with_yapp_under_the_last_component_of_the_name_in_its_header() {
    let mut desk = Desk::connected();
    assert_eq!(desk.enters("~yd"), []);
    assert_eq!(desk.hears(b"\x05\x01"), [sends(b"\x06\x01")]);
    assert_eq!(desk.hears(b"\x01\x0c../A.ZIP\x0012\x00"), [creates("A.ZIP")]);
    assert_eq!(desk.file(yapp(FileEvent::Opened)), [sends(b"\x06\x02")]);
    desk.now += Duration::from_secs(2);
    assert_eq!(desk.hears(b"\x02\x08abcdefgh"), [writes(b"abcdefgh")]);
    let status = "─ N7LEM-3 on vhf ─ connected 0:02 ─ 0 resent ─ A.ZIP: 8 of 12, 4 a second ──";
    assert_eq!(desk.screen()[STATUS], status);
    let acts = desk.hears(b"\x02\x04ijkl\x03\x01");
    assert_eq!(acts, [writes(b"ijkl"), Act::File(FileAct::Close)]);
    assert_eq!(desk.file(yapp(FileEvent::Closed)), [sends(b"\x06\x03")]);
    assert_eq!(desk.hears(b"\x04\x01"), [sends(b"\x06\x04")]);
    assert_eq!(desk.hears(b"N7LEM>"), []);
    assert_eq!(desk.screen()[2..4], [" *** A.ZIP was received: 12 octets.", " N7LEM>"]);
}

#[test]
fn a_file_is_received_under_the_name_the_operator_gives() {
    let mut desk = Desk::connected();
    desk.enters("~yd new.zip");
    desk.hears(b"\x05\x01");
    assert_eq!(desk.hears(b"\x01\x08A.ZIP\x005\x00"), [creates("new.zip")]);
}

#[test]
fn a_name_that_begins_with_a_dot_or_a_file_that_exists_is_refused() {
    let mut desk = Desk::connected();
    desk.enters("~yd");
    desk.hears(b"\x05\x01");
    assert_eq!(
        desk.hears(b"\x01\x0b.profile\x005\x00"),
        [sends(b"\x15\x1athe name begins with a dot")]
    );
    desk.enters("~yd");
    desk.hears(b"\x05\x01");
    desk.hears(b"\x01\x08A.ZIP\x005\x00");
    let why = Text::new("A.ZIP exists");
    let acts = desk.file(yapp(FileEvent::Refused { why }));
    assert_eq!(acts, [sends(b"\x15\x0cA.ZIP exists")]);
    assert_eq!(
        desk.screen()[2..4],
        [
            " *** The file was not received: the name begins with a dot.",
            " *** A.ZIP was not received: A.ZIP exists.",
        ]
    );
}

#[test]
fn a_transfer_is_stopped_and_the_far_end_confirms_it() {
    let mut desk = Desk::connected();
    desk.file(Came::YappOpened { header: a_zip() });
    assert_eq!(desk.enters("~s"), [sends(b"\x18\x17stopped by the operator")]);
    assert_eq!(desk.enters("lm"), []);
    assert_eq!(desk.hears(b"\x06\x05"), [sends(b"lm\r")]);
    assert_eq!(desk.screen()[2], " *** A.ZIP was not sent: stopped by the operator.");
}

#[test]
fn three_minutes_of_silence_cancel_and_the_time_we_were_still_sending_does_not_count() {
    let mut desk = Desk::connected();
    desk.enters("~yd");
    desk.hears(b"\x05\x01");
    desk.now += Duration::from_secs(179);
    assert_eq!(desk.counts(0, 2, 0), []);
    desk.now += Duration::from_secs(179);
    assert_eq!(desk.counts(2, 2, 0), []);
    desk.now += Duration::from_secs(1);
    let acts = desk.counts(2, 2, 0);
    assert_eq!(acts, [sends(b"\x18\x21nothing arrived for three minutes")]);
}

#[test]
fn a_file_half_received_is_removed_when_the_call_ends() {
    let mut desk = Desk::connected();
    desk.enters("~yd");
    desk.hears(b"\x05\x01\x01\x08A.ZIP\x005\x00");
    desk.file(yapp(FileEvent::Opened));
    assert_eq!(desk.ends(false, "timed out"), [Act::File(FileAct::Remove)]);
    assert_eq!(desk.screen()[2], " *** A.ZIP was not received: the call ended.");
}

#[test]
fn yapp_from_the_far_end_is_text_until_the_operator_asks_for_a_file() {
    let mut desk = Desk::connected();
    assert_eq!(desk.hears(b"\x05\x01\x01\x08A.ZIP\x005\x00"), []);
    assert_eq!(desk.screen()[2], " A.ZIP5");
}

#[test]
fn one_file_moves_at_a_time_and_only_while_there_is_a_call() {
    let mut desk = Desk::connected();
    desk.enters("~yd");
    assert_eq!(desk.enters("~yu A.ZIP"), []);
    let refused = " *** Another file is being sent or received.  ~s stops it.";
    assert_eq!(desk.screen()[2], refused);
    desk.ends(true, "disconnected");
    assert_eq!(desk.enters("~yd"), []);
    assert_eq!(desk.screen()[5], " *** There is no call.");
}

#[test]
fn the_time_of_a_call_has_hours_when_it_needs_them() {
    assert_eq!(clock(Duration::from_secs(59)), "0:59");
    assert_eq!(clock(Duration::from_secs(3599)), "59:59");
    assert_eq!(clock(Duration::from_secs(3661)), "1:01:01");
}
