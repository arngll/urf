// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use urf::types::station;

fn node() -> station::Id {
    station::Id::parse("N0CALL").expect("N0CALL is a station")
}

fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split(|octet| *octet == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

pub fn nntp(data: &[u8]) {
    let mut session = crate::session::Session::new(node());
    let _ = session.on_connect();
    for line in lines(data) {
        let _ = session.process_line(line, Timestamp::UNIX_EPOCH);
    }
}
