// SPDX-License-Identifier: ISC

use std::fmt;

use urf::ax25;
use urf::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Path {
    pub(crate) dst: station::Id,
    pub(crate) via: ax25::wire::Path,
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

    fn try_from(text: &str) -> Result<Self, Error> {
        let mut words = text.split([' ', ',']).filter(|w| !w.is_empty()).peekable();
        let dst = words.next().ok_or(Error::Empty)?;
        if words
            .peek()
            .is_some_and(|w| w.eq_ignore_ascii_case("V") || w.eq_ignore_ascii_case("VIA"))
        {
            words.next();
        }
        let call = |w: &str| {
            station::Id::try_from(w).map_err(|e| Error::Callsign(w.to_owned(), e.to_string()))
        };
        let dst = call(dst)?;
        let via = words.map(call).collect::<Result<Vec<_>, _>>()?;
        let via = ax25::wire::Path::new(via).map_err(|_| Error::TooLong)?;
        Ok(Self { dst, via })
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.dst.fmt(f)?;
        for (n, hop) in self.via.iter().enumerate() {
            f.write_str(if n == 0 { " VIA " } else { "," })?;
            hop.fmt(f)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    #[test]
    fn a_path_is_a_callsign_and_up_to_eight_digipeaters() {
        assert_eq!(Path::try_from("cq"), Ok(Path { dst: id("CQ"), via: ax25::wire::Path::DIRECT }));
        let aprs = Path {
            dst: id("APRS"),
            via: ax25::wire::Path::new(vec![id("WIDE1-1"), id("WIDE2-1")]).unwrap(),
        };
        assert_eq!(Path::try_from("APRS VIA WIDE1-1,WIDE2-1"), Ok(aprs.clone()));
        assert_eq!(Path::try_from("aprs v wide1-1, wide2-1"), Ok(aprs.clone()));
        assert_eq!(Path::try_from("aprs wide1-1 wide2-1"), Ok(aprs.clone()));
        assert_eq!(aprs.to_string(), "APRS VIA WIDE1-1,WIDE2-1");
        assert_eq!(Path { dst: id("CQ"), via: ax25::wire::Path::DIRECT }.to_string(), "CQ");
        assert_eq!(Path::try_from("  "), Err(Error::Empty));
        assert_eq!(Path::try_from("CQ VIA A1,A2,A3,A4,A5,A6,A7,A8,A9"), Err(Error::TooLong));
        let reason = station::Id::try_from("1234567890").unwrap_err().to_string();
        assert_eq!(
            Path::try_from("CQ VIA 1234567890"),
            Err(Error::Callsign("1234567890".into(), reason))
        );
    }
}
