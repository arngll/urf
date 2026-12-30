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
    let line = line.trim_ascii_start();
    let command_end = line.iter().position(u8::is_ascii_whitespace)?;
    let (command, names) = line.split_at(command_end);
    let msg_type = match command.to_ascii_uppercase().as_slice() {
        b"S" | b"SP" => message::Type::Personal,
        b"SB" => message::Type::Bulletin,
        b"ST" => message::Type::Traffic,
        _ => return None,
    };
    Some(parse_header(msg_type, names.trim_ascii_start()))
}

fn recipient(names: &[u8]) -> Result<(message::Recipient, &[u8]), Malformed> {
    let ends_name = |octet: &u8| octet.is_ascii_whitespace() || matches!(octet, b'@' | b'<' | b'$');
    let name_end = names.iter().position(ends_name).unwrap_or(names.len());
    let (name, marked) = names.split_at(name_end);
    if name.is_empty() {
        return Err(Malformed::Missing(Field::Recipient));
    }
    let to = message::Recipient::new(name).ok_or(Malformed::Invalid(Field::Recipient))?;
    Ok((to, marked))
}

fn parse_header(msg_type: message::Type, names: &[u8]) -> Result<proposal::Header, Malformed> {
    let (to, marked) = recipient(names)?;
    let mut words = marked.split(u8::is_ascii_whitespace).filter(|word| !word.is_empty());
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
