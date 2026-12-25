// SPDX-License-Identifier: ISC

use urf::station;
use urf_mail::message::{Destination, Header, Status, Type};

const COLUMNS: usize = 80;
const CUT: &str = "...";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Notice {
    pub(super) user: station::Callsign,
    pub(super) text: String,
}

impl Notice {
    pub(super) fn of(header: &Header, bbs: &station::Id) -> Option<Self> {
        if header.msg_type != Type::Personal || header.status() != Status::New {
            return None;
        }
        let Destination::Station { to, .. } = &header.dst else { return None };
        let user = station::Callsign::new(to).ok()?;
        let said = format!("*** {bbs}: new message from {}: {}", header.from, header.subject);
        Some(Self { user, text: format!("\n{}\n", one_line(&said)) })
    }
}

fn one_line(said: &str) -> String {
    let line: String = said.chars().filter(|c| !c.is_control()).collect();
    if line.chars().count() <= COLUMNS {
        return line;
    }
    let kept: String = line.chars().take(COLUMNS - CUT.len()).collect();
    format!("{kept}{CUT}")
}

#[cfg(test)]
mod tests;
