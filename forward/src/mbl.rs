// SPDX-License-Identifier: ISC

use urf_mail::message;

use crate::fbb::proposal;

pub fn parse_send_line(line: impl AsRef<[u8]>) -> Option<proposal::Header> {
    let mut words = line.as_ref().split(u8::is_ascii_whitespace).filter(|word| !word.is_empty());
    let msg_type = match words.next()?.to_ascii_uppercase().as_slice() {
        b"S" | b"SP" => message::Type::Personal,
        b"SB" => message::Type::Bulletin,
        b"ST" => message::Type::Traffic,
        _ => return None,
    };
    let to = message::Recipient::new(words.next()?)?;
    let mut from = None;
    let mut at_bbs = None;
    let mut bid = None;
    while let Some(word) = words.next() {
        let (marker, rest) = word.split_first()?;
        let value = if rest.is_empty() { words.next()? } else { rest };
        match marker {
            b'<' => from = Some(message::Originator::parse(value).ok()?),
            b'@' => at_bbs = Some(message::At::new(value)?),
            b'$' => bid = Some(message::Bid::new(value)?),
            _ => return None,
        }
    }
    Some(proposal::Header { msg_type, from: from?, to, at_bbs, bid: bid? })
}

pub(crate) fn send_line(header: &proposal::Header) -> Vec<u8> {
    let mut line = format!("S{} ", header.msg_type).into_bytes();
    line.extend_from_slice(&header.to);
    if let Some(at) = &header.at_bbs {
        line.extend_from_slice(b" @ ");
        line.extend_from_slice(at);
    }
    line.extend_from_slice(b" < ");
    line.extend_from_slice(proposal::proposed_from(&header.from));
    line.extend_from_slice(b" $");
    line.extend_from_slice(&header.bid);
    line.push(b'\r');
    line
}

#[cfg(test)]
mod tests;
