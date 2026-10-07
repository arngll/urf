// SPDX-License-Identifier: ISC

use std::fmt;

use protocol::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Path {
    pub(crate) dst: station::Id,
    pub(crate) via: Vec<station::Id>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum Error {
    #[error("no callsign")]
    Empty,
    #[error("{0}: {1}")]
    Callsign(String, String),
    #[error("more than {MAX_VIA} digipeaters")]
    TooLong,
}

const MAX_VIA: usize = 8;

impl TryFrom<&str> for Path {
    type Error = Error;

    fn try_from(_text: &str) -> Result<Self, Error> {
        Err(Error::Empty)
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.dst.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    #[test]
    #[ignore = "utncemud-k02: a path is a callsign and up to eight digipeaters, VIA optional"]
    fn a_path_is_a_callsign_and_up_to_eight_digipeaters() {
        assert_eq!(Path::try_from("cq"), Ok(Path { dst: id("CQ"), via: vec![] }));
        let aprs = Path { dst: id("APRS"), via: vec![id("WIDE1-1"), id("WIDE2-1")] };
        assert_eq!(Path::try_from("APRS VIA WIDE1-1,WIDE2-1"), Ok(aprs.clone()));
        assert_eq!(Path::try_from("aprs v wide1-1, wide2-1"), Ok(aprs.clone()));
        assert_eq!(Path::try_from("aprs wide1-1 wide2-1"), Ok(aprs.clone()));
        assert_eq!(aprs.to_string(), "APRS VIA WIDE1-1,WIDE2-1");
        assert_eq!(Path { dst: id("CQ"), via: vec![] }.to_string(), "CQ");
        assert_eq!(Path::try_from("  "), Err(Error::Empty));
        assert_eq!(Path::try_from("CQ VIA A1,A2,A3,A4,A5,A6,A7,A8,A9"), Err(Error::TooLong));
        let reason = station::Id::try_from("1234567890").unwrap_err().to_string();
        assert_eq!(
            Path::try_from("CQ VIA 1234567890"),
            Err(Error::Callsign("1234567890".into(), reason))
        );
    }
}
