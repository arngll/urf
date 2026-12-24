// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use urf::types::station;

fn node() -> station::Id {
    station::Id::parse("N0CALL").expect("N0CALL is a station")
}

fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split(|octet| *octet == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

pub fn smtp(data: &[u8]) {
    for gateway in [false, true] {
        let mut session = crate::smtp::Session::new(node(), gateway);
        let _ = session.on_connect();
        for line in lines(data) {
            let _ = session.process_line(line);
        }
    }
}

pub fn pop3(data: &[u8]) {
    let mut session = crate::pop3::Session::new(node());
    let _ = session.on_connect();
    for line in lines(data) {
        let _ = session.process_line(&String::from_utf8_lossy(line));
    }
}

pub fn nntp(data: &[u8]) {
    let mut session = crate::nntp::session::Session::new(node());
    let _ = session.on_connect();
    for line in lines(data) {
        let _ = session.process_line(line, Timestamp::UNIX_EPOCH);
    }
}
