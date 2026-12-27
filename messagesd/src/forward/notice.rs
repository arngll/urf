// SPDX-License-Identifier: ISC

use bstr::{BString, ByteSlice};
use urf::station;
use urf_mail::message::{Destination, Header, Status, Type};
use urf_mail::octets;

const COLUMNS: usize = 80;
const CUT: &str = "...";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Notice {
    pub(super) user: station::Callsign,
    pub(super) text: BString,
}

impl Notice {
    pub(super) fn of(header: &Header, bbs: &station::Id) -> Option<Self> {
        if header.msg_type != Type::Personal || header.status() != Status::New {
            return None;
        }
        let Destination::Station { to, .. } = &header.dst else { return None };
        let user = octets::parse::<station::Callsign>(to)?;
        let from = octets::between("new message from ", header.from.to_bstring(), ": ");
        let begun = octets::between(&format!("*** {bbs}: "), from, "");
        let said = bstr::concat([begun.as_bstr(), &header.subject]);
        Some(Self { user, text: octets::between("\n", cut(said.into()), "\n") })
    }
}

fn cut(line: BString) -> BString {
    if octets::cut(line.as_bstr(), COLUMNS).len() == line.len() {
        return line;
    }
    octets::between("", octets::cut(line.as_bstr(), COLUMNS - CUT.len()), CUT)
}

#[cfg(test)]
mod tests;
