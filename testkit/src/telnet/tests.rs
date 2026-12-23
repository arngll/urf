// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn negotiations_are_stripped_and_an_escaped_iac_is_kept() {
    assert_eq!(
        strip_telnet(&[0xFF, 0xFB, 0x01, b'h', b'i', 0xFF, 0xF1, b'!', 0xFF, 0xFF, b'x']),
        b"hi!\xFFx"
    );
    assert_eq!(strip_telnet(&[b'a', 0xFF]), b"a");
}

/// Text that arrives in the same read as the expected string, but after
/// it, is kept for the next call.
#[test]
fn what_arrives_with_an_answer_is_the_start_of_the_next() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .write_all(b"callsign: password: KZ2X, waiting.\r\n*** call from W1AW\r\nhello\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
    });
    let mut telnet = Telnet::connect(port, Duration::from_secs(5));
    assert_eq!(telnet.expect("callsign: ", Duration::from_secs(5)), "callsign: ");
    assert_eq!(telnet.expect("password: ", Duration::from_secs(5)), "password: ");
    assert_eq!(
        telnet.expect("*** call from", Duration::from_secs(5)),
        "KZ2X, waiting.\r\n*** call from"
    );
    assert_eq!(telnet.expect("hello", Duration::from_secs(5)), " W1AW\r\nhello");
    assert_eq!(telnet.seen(), "callsign: password: KZ2X, waiting.\r\n*** call from W1AW\r\nhello");
    server.join().unwrap();
}

#[test]
fn a_line_said_is_terminated_and_a_closed_line_ends_the_conversation() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut heard = [0u8; 7];
        stream.read_exact(&mut heard).unwrap();
        stream.write_all(&heard).unwrap();
    });
    let mut telnet = Telnet::connect(port, Duration::from_secs(5));
    telnet.say("hello");
    assert_eq!(
        telnet.try_expect("bye", Duration::from_secs(5)),
        Err("telnet closed before \"bye\"; the conversation:\nhello\r\n".to_owned())
    );
    server.join().unwrap();
}

#[test]
fn a_wait_without_a_limit_ends_when_the_text_arrives_or_the_line_closes() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"user: KZ2X").unwrap();
    });
    let mut telnet = Telnet::connect(port, Duration::from_secs(5));
    assert_eq!(telnet.hears("user: "), Ok("user: ".to_owned()));
    assert_eq!(
        telnet.hears("password: "),
        Err("telnet closed before \"password: \"; the conversation:\nuser: KZ2X".to_owned())
    );
    server.join().unwrap();
}

#[test]
#[should_panic(expected = "no \"bye\" within 100ms; the conversation so far:\n\nhello")]
fn what_does_not_arrive_in_time_fails_the_test_with_the_conversation() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let _server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"hello").unwrap();
        finished.recv().ok();
    });
    let mut telnet = Telnet::connect(port, Duration::from_secs(5));
    let _done = done;
    telnet.expect("bye", Duration::from_millis(100));
}
