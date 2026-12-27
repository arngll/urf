// SPDX-License-Identifier: ISC

use urf_mail::message;

use crate::fbb::proposal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "UPPERCASE")]
pub enum Field {
    Recipient,
    Sender,
    Bbs,
    Bid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Malformed {
    #[error("MISSING {0}")]
    Missing(Field),
    #[error("INVALID {0}")]
    Invalid(Field),
    #[error("EXTRA WORD")]
    ExtraWord,
}

pub fn parse_send_line(line: impl AsRef<[u8]>) -> Option<Result<proposal::Header, Malformed>> {
    let line = line.as_ref();
    let names_sender_or_bid = line.iter().any(|octet| matches!(octet, b'<' | b'$'));
    if !names_sender_or_bid {
        return None;
    }
    let mut words = line.split(u8::is_ascii_whitespace).filter(|word| !word.is_empty());
    let msg_type = match words.next()?.to_ascii_uppercase().as_slice() {
        b"S" | b"SP" => message::Type::Personal,
        b"SB" => message::Type::Bulletin,
        b"ST" => message::Type::Traffic,
        _ => return None,
    };
    let to = words.next()?;
    Some(parse_header(msg_type, to, words))
}

fn parse_header<'a>(
    msg_type: message::Type,
    to: &[u8],
    mut words: impl Iterator<Item = &'a [u8]>,
) -> Result<proposal::Header, Malformed> {
    let to = message::Recipient::new(to).ok_or(Malformed::Invalid(Field::Recipient))?;
    let mut from = None;
    let mut at_bbs = None;
    let mut bid = None;
    while let Some(word) = words.next() {
        let (marker, joined) = word.split_at(1);
        let mut name = |field| match joined {
            [] => words.next().ok_or(Malformed::Missing(field)),
            joined => Ok(joined),
        };
        match marker {
            b"<" => {
                let name = name(Field::Sender)?;
                let sender = message::Originator::parse(name);
                from = Some(sender.map_err(|_| Malformed::Invalid(Field::Sender))?);
            }
            b"@" => {
                let name = name(Field::Bbs)?;
                at_bbs = Some(message::At::new(name).ok_or(Malformed::Invalid(Field::Bbs))?);
            }
            b"$" => {
                let name = name(Field::Bid)?;
                bid = Some(message::Bid::new(name).ok_or(Malformed::Invalid(Field::Bid))?);
            }
            _ => return Err(Malformed::ExtraWord),
        }
    }
    let from = from.ok_or(Malformed::Missing(Field::Sender))?;
    let bid = bid.ok_or(Malformed::Missing(Field::Bid))?;
    Ok(proposal::Header { msg_type, from, to, at_bbs, bid })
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
