// SPDX-License-Identifier: ISC

//! Parses the text after CONNECT into a destination.  A callsign alone is a
//! NET/ROM circuit, which packetd routes.  A port and a callsign, with
//! digipeaters after VIA, is an AX.25 link.  Ten digits, with or without a
//! callsign after them, is a ROSE circuit.

use crate::definitions::Diagnostic;
use bstr::BString;
use urf::port;
use urf::rose;
use urf::station;
use urf_mail::octets;
use winnow::ascii::multispace1;
use winnow::combinator::{delimited, preceded, separated};
use winnow::prelude::*;
use winnow::token::{take_till, take_while};

/// The usage line shown when CONNECT cannot parse its arguments.
pub(crate) const USAGE: &str = "C[ONNECT] address | port address [VIA digi,...] | x121 [address]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Netrom { dst: station::Id },
    Ax25 { port: port::Num, dst: station::Id, via: Vec<station::Id> },
    Rose { dst: rose::Address, called: Option<station::Id> },
}

fn usage() -> Diagnostic {
    Diagnostic::Usage(USAGE.to_owned())
}

fn malformed(what: impl Into<BString>) -> Diagnostic {
    Diagnostic::Malformed { verb: "CONNECT".to_owned(), what: what.into() }
}

fn station_id(raw: &str) -> Result<station::Id, Diagnostic> {
    if raw.eq_ignore_ascii_case("via") {
        return Err(usage());
    }
    raw.parse::<station::Id>().map_err(|e| malformed(format!("bad address '{raw}': {e}")))
}

impl Target {
    /// Parse the text after CONNECT.
    pub(crate) fn parse(text: impl AsRef<[u8]>) -> Result<Self, Diagnostic> {
        let text = text.as_ref().trim_ascii();
        let mut input = std::str::from_utf8(text)
            .map_err(|_| malformed(octets::between("bad address '", text, "'")))?;
        let first = word.parse_next(&mut input).map_err(|_| usage())?;
        if let Ok(dst) = first.parse::<rose::Address>() {
            let called = next_word(&mut input).map(station_id).transpose()?;
            if !input.trim().is_empty() {
                return Err(usage());
            }
            return Ok(Self::Rose { dst, called });
        }
        if first.bytes().all(|b| b.is_ascii_digit()) {
            let port =
                if first.len() < rose::DIGITS { first.parse::<port::Num>().ok() } else { None };
            let port = port.ok_or_else(|| {
                malformed(format!(
                    "{first} is not a port (1-65535) or an X.121 address (10 digits)"
                ))
            })?;
            let dst = station_id(next_word(&mut input).ok_or_else(usage)?)?;
            let via = match next_word(&mut input) {
                None => Vec::new(),
                Some(word) if word.eq_ignore_ascii_case("via") => {
                    let via: Vec<station::Id> = digis
                        .parse_next(&mut input)
                        .map_err(|_| usage())?
                        .into_iter()
                        .map(station_id)
                        .collect::<Result<_, _>>()?;
                    if via.is_empty() {
                        return Err(usage());
                    }
                    via
                }
                Some(_) => return Err(usage()),
            };
            return Ok(Self::Ax25 { port, dst, via });
        }
        let dst = station_id(first)?;
        match next_word(&mut input) {
            None => Ok(Self::Netrom { dst }),
            Some(word) if word.eq_ignore_ascii_case("via") => Err(malformed(
                "digipeaters need a port: CONNECT port address VIA digi,...".to_owned(),
            )),
            Some(_) => Err(usage()),
        }
    }
}

fn word<'a>(input: &mut &'a str) -> ModalResult<&'a str> {
    take_while(1.., |c: char| !c.is_whitespace()).parse_next(input)
}

fn next_word<'a>(input: &mut &'a str) -> Option<&'a str> {
    preceded(multispace1, word).parse_next(input).ok()
}

fn digis<'a>(input: &mut &'a str) -> ModalResult<Vec<&'a str>> {
    let apart = |c: char| c == ',' || c.is_whitespace();
    delimited(
        take_while(0.., apart),
        separated(0.., take_till(1.., apart), take_while(1.., apart)),
        take_while(0.., apart),
    )
    .parse_next(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    #[test]
    fn what_the_operator_typed_is_named_whole_when_it_is_not_a_target() {
        assert_eq!(
            Target::parse("VK2DOT-651001").unwrap_err().to_bstring(),
            "*** CONNECT: bad address 'VK2DOT-651001': invalid SSID format: 651001"
        );
    }

    #[test]
    fn the_usage_line_says_what_follows_connect() {
        assert_eq!(
            Target::parse("").unwrap_err().to_bstring(),
            "*** Usage: C[ONNECT] address | port address [VIA digi,...] | x121 [address]"
        );
    }

    #[test]
    fn an_address_is_a_netrom_circuit() {
        assert_eq!(Target::parse("VK2DOT").unwrap(), Target::Netrom { dst: id("VK2DOT") });
        assert_eq!(Target::parse("vk2dot-2").unwrap(), Target::Netrom { dst: id("VK2DOT-2") });
        assert_eq!(
            Target::parse("VK2DOT VIA N1ABC").unwrap_err().to_bstring(),
            "*** CONNECT: digipeaters need a port: CONNECT port address VIA digi,..."
        );
        assert_eq!(
            Target::parse("VK2DOT extra").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("V!").unwrap_err().to_bstring(),
            format!("*** CONNECT: bad address 'V!': {}", "V!".parse::<station::Id>().unwrap_err())
        );
    }

    #[test]
    fn a_port_and_an_address_are_an_ax25_link_with_its_digipeaters() {
        assert_eq!(
            Target::parse("1 VK2DOT").unwrap(),
            Target::Ax25 { port: port::Num::new(1).unwrap(), dst: id("VK2DOT"), via: vec![] }
        );
        assert_eq!(
            Target::parse("2 VK2DOT via N1ABC,N2ABC N3ABC").unwrap(),
            Target::Ax25 {
                port: port::Num::new(2).unwrap(),
                dst: id("VK2DOT"),
                via: vec![id("N1ABC"), id("N2ABC"), id("N3ABC")]
            }
        );
        assert_eq!(
            Target::parse("1 W1VIA").unwrap(),
            Target::Ax25 { port: port::Num::new(1).unwrap(), dst: id("W1VIA"), via: vec![] },
            "an address with VIA in it is an address"
        );
        assert_eq!(Target::parse("1").unwrap_err().to_bstring(), format!("*** Usage: {USAGE}"));
        assert_eq!(
            Target::parse("1 VK2DOT VIA").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("1 VK2DOT N1ABC").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("70000 N0CALL").unwrap_err().to_bstring(),
            "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)"
        );
        assert_eq!(
            Target::parse("20436510011").unwrap_err().to_bstring(),
            "*** CONNECT: 20436510011 is not a port (1-65535) or an X.121 address (10 digits)"
        );
    }

    #[test]
    fn ten_digits_are_a_rose_circuit_with_an_address_or_not() {
        assert_eq!(
            Target::parse("2043651001").unwrap(),
            Target::Rose { dst: "2043651001".parse::<rose::Address>().unwrap(), called: None }
        );
        assert_eq!(
            Target::parse("2043-651001").unwrap(),
            Target::Rose { dst: "2043651001".parse::<rose::Address>().unwrap(), called: None }
        );
        assert_eq!(
            Target::parse("0000000001 N0CALL").unwrap(),
            Target::Rose {
                dst: "0000000001".parse::<rose::Address>().unwrap(),
                called: Some(id("N0CALL"))
            }
        );
        assert_eq!(
            Target::parse("2043-651001 N0CALL").unwrap(),
            Target::Rose {
                dst: "2043651001".parse::<rose::Address>().unwrap(),
                called: Some(id("N0CALL"))
            }
        );
        assert_eq!(
            Target::parse("2043651001 VIA N1CALL").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("0000000001 N0CALL N1CALL").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(Target::parse("").unwrap_err().to_bstring(), format!("*** Usage: {USAGE}"));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn id() -> impl Strategy<Value = station::Id> {
            any::<station::Id>().prop_filter("VIA is a keyword", |id| id.to_string() != "VIA")
        }

        fn target() -> impl Strategy<Value = Target> {
            prop_oneof![
                id().prop_filter("digits alone are a port", |dst| {
                    !dst.to_string().bytes().all(|b| b.is_ascii_digit())
                })
                .prop_map(|dst| Target::Netrom { dst }),
                (1u16.., id(), proptest::collection::vec(id(), 0..4)).prop_map(
                    |(port, dst, via)| {
                        Target::Ax25 { port: port::Num::new(port).unwrap(), dst, via }
                    }
                ),
                ("[0-9]{10}", proptest::option::of(id())).prop_map(|(dst, called)| Target::Rose {
                    dst: dst.parse::<rose::Address>().unwrap(),
                    called,
                }),
            ]
        }

        fn typed(target: &Target) -> String {
            match target {
                Target::Netrom { dst } => dst.to_string(),
                Target::Ax25 { port, dst, via } if via.is_empty() => format!("{port} {dst}"),
                Target::Ax25 { port, dst, via } => {
                    let via: Vec<String> = via.iter().map(ToString::to_string).collect();
                    format!("{port} {dst} VIA {}", via.join(","))
                }
                Target::Rose { dst, called: None } => dst.to_string(),
                Target::Rose { dst, called: Some(called) } => format!("{dst} {called}"),
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_target_reads_back_as_it_is_typed(target in target()) {
                prop_assert_eq!(Target::parse(typed(&target)).map_err(|e| e.to_bstring()), Ok(target));
            }

            #[test]
            fn any_text_is_a_target_or_is_refused(text in any::<String>(), words in "([0-9A-Za-z,-]{1,10} ?){0,6}") {
                let _ = Target::parse(&text);
                let _ = Target::parse(&words);
            }
        }
    }
}
