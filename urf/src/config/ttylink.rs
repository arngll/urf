// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::num::NonZeroUsize;

use super::services::Address;
use crate::types::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtyLink {
    pub addresses: Vec<Address>,
    pub operator: Operator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    pub address: SocketAddr,
    pub callsign: station::Callsign,
    pub slots: NonZeroUsize,
    pub busy: Option<String>,
    pub away: Option<String>,
}

impl Operator {
    pub fn busy(&self, bbs: &str) -> String {
        self.busy.clone().unwrap_or_else(|| {
            format!("The operator is busy.  Leave mail for {} at {bbs}.", self.callsign)
        })
    }

    pub fn away(&self, bbs: &str) -> String {
        self.away.clone().unwrap_or_else(|| {
            format!("The operator is away.  Leave mail for {} at {bbs}.", self.callsign)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operator(busy: Option<&str>) -> Operator {
        Operator {
            address: "127.0.0.1:9030".parse().unwrap(),
            callsign: station::Callsign::new("KZ2X").unwrap(),
            slots: NonZeroUsize::MIN,
            busy: busy.map(str::to_owned),
            away: None,
        }
    }

    #[test]
    fn the_texts_tell_a_caller_to_leave_mail_unless_the_operator_says_otherwise() {
        assert_eq!(
            operator(None).busy("N7LEM"),
            "The operator is busy.  Leave mail for KZ2X at N7LEM."
        );
        assert_eq!(
            operator(None).away("N7LEM"),
            "The operator is away.  Leave mail for KZ2X at N7LEM."
        );
        assert_eq!(operator(Some("Later.")).busy("N7LEM"), "Later.");
    }
}
