// SPDX-License-Identifier: ISC

//! Where CONNECT goes, from the text after it: a callsign is a
//! NET/ROM circuit the engine routes; a port and a callsign, with
//! digipeaters after VIA, is an AX.25 link; ten digits, with a
//! callsign after them or not, is a ROSE circuit.

use crate::command::definitions::Diagnostic;
use urf::types::port;
use urf::types::rose;
use urf::types::station;
use winnow::ascii::multispace1;
use winnow::combinator::{delimited, preceded, separated};
use winnow::prelude::*;
use winnow::token::{take_till, take_while};

/// The one line of usage CONNECT answers a line it cannot read with.
pub(crate) const USAGE: &str =
    "C[ONNECT] callsign | port callsign [VIA digi,...] | x121 [callsign]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Netrom { dst: station::Id },
    Ax25 { port: port::Num, dst: station::Id, via: Vec<station::Id> },
    Rose { dst: rose::Address, called: Option<station::Id> },
}

fn usage() -> Diagnostic {
    Diagnostic::Usage(USAGE.to_owned())
}

fn malformed(what: String) -> Diagnostic {
    Diagnostic::Malformed { verb: "CONNECT".to_owned(), what }
}

fn station_id(raw: &str) -> Result<station::Id, Diagnostic> {
    if raw.eq_ignore_ascii_case("via") {
        return Err(usage());
    }
    station::Id::parse(raw).map_err(|e| malformed(format!("bad callsign '{raw}': {e}")))
}

impl Target {
    /// The text after CONNECT, as typed.
    pub(crate) fn parse(text: &str) -> Result<Self, Diagnostic> {
        let mut input = text.trim();
        let first = word.parse_next(&mut input).map_err(|_| usage())?;
        if first.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(dst) = rose::Address::parse(first) {
                let called = next_word(&mut input).map(station_id).transpose()?;
                if !input.trim().is_empty() {
                    return Err(usage());
                }
                return Ok(Self::Rose { dst, called });
            }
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
                "digipeaters need a port: CONNECT port callsign VIA digi,...".to_owned(),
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
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn what_the_operator_typed_is_named_whole_when_it_is_not_a_target() {
        assert_eq!(
            Target::parse("2043-651001").unwrap_err().to_string(),
            "*** CONNECT: bad callsign '2043-651001': invalid SSID format: 651001"
        );
    }

    #[test]
    fn a_callsign_is_a_netrom_circuit() {
        assert_eq!(Target::parse("VK2DOT").unwrap(), Target::Netrom { dst: id("VK2DOT") });
        assert_eq!(Target::parse("vk2dot-2").unwrap(), Target::Netrom { dst: id("VK2DOT-2") });
        assert_eq!(
            Target::parse("VK2DOT VIA N1ABC").unwrap_err().to_string(),
            "*** CONNECT: digipeaters need a port: CONNECT port callsign VIA digi,..."
        );
        assert_eq!(
            Target::parse("VK2DOT extra").unwrap_err().to_string(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("V!").unwrap_err().to_string(),
            format!("*** CONNECT: bad callsign 'V!': {}", station::Id::parse("V!").unwrap_err())
        );
    }

    #[test]
    fn a_port_and_a_callsign_are_an_ax25_link_with_its_digipeaters() {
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
            "a callsign with VIA in it is a callsign"
        );
        assert_eq!(Target::parse("1").unwrap_err().to_string(), format!("*** Usage: {USAGE}"));
        assert_eq!(
            Target::parse("1 VK2DOT VIA").unwrap_err().to_string(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("1 VK2DOT N1ABC").unwrap_err().to_string(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("70000 N0CALL").unwrap_err().to_string(),
            "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)"
        );
        assert_eq!(
            Target::parse("20436510011").unwrap_err().to_string(),
            "*** CONNECT: 20436510011 is not a port (1-65535) or an X.121 address (10 digits)"
        );
    }

    #[test]
    fn ten_digits_are_a_rose_circuit_with_a_callsign_or_not() {
        assert_eq!(
            Target::parse("2043651001").unwrap(),
            Target::Rose { dst: rose::Address::parse("2043651001").unwrap(), called: None }
        );
        assert_eq!(
            Target::parse("0000000001 N0CALL").unwrap(),
            Target::Rose {
                dst: rose::Address::parse("0000000001").unwrap(),
                called: Some(id("N0CALL"))
            }
        );
        assert_eq!(
            Target::parse("2043651001 VIA N1CALL").unwrap_err().to_string(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("0000000001 N0CALL N1CALL").unwrap_err().to_string(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(Target::parse("").unwrap_err().to_string(), format!("*** Usage: {USAGE}"));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn id() -> impl Strategy<Value = station::Id> {
            ("[A-Z0-9]{1,6}", 0u8..=15)
                .prop_map(|(call, ssid)| {
                    station::Id::new(
                        station::Callsign::new(&call).unwrap(),
                        station::Ssid::from_repr(ssid).unwrap(),
                    )
                })
                .prop_filter("VIA is a keyword", |id| id.to_string() != "VIA")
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
                    dst: rose::Address::parse(&dst).unwrap(),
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
                prop_assert_eq!(Target::parse(&typed(&target)).map_err(|e| e.to_string()), Ok(target));
            }

            #[test]
            fn any_text_is_a_target_or_is_refused(text in any::<String>(), words in "([0-9A-Za-z,-]{1,10} ?){0,6}") {
                let _ = Target::parse(&text);
                let _ = Target::parse(&words);
            }
        }
    }
}
