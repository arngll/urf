// SPDX-License-Identifier: ISC

//! Parses the text after CONNECT into a destination.  A callsign alone is a
//! NET/ROM circuit, which packetd routes.  A port and a callsign, with
//! digipeaters after VIA, is an AX.25 link.  Ten digits, with or without a
//! callsign after them, is a ROSE circuit.

use std::collections::BTreeMap;
use std::fmt;

use winnow::ascii::multispace1;
use winnow::combinator::{delimited, preceded, separated};
use winnow::prelude::*;
use winnow::token::{take_till, take_while};

use crate::port;
use crate::rose;
use crate::station;
use crate::transport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Netrom { dst: station::Id },
    Ax25 { port: Option<Port>, dst: station::Id, via: Vec<station::Id> },
    Rose { dst: rose::Address, called: Option<station::Id> },
    Flexnet { dst: station::Id },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Port {
    Number(port::Num),
    Name(port::Name),
}

impl Port {
    pub fn find<'a>(
        &self,
        ports: &'a BTreeMap<port::Num, transport::Port>,
    ) -> Option<&'a port::Name> {
        match self {
            Self::Number(num) => transport::named(ports, *num),
            Self::Name(name) => transport::matching(ports, name),
        }
    }
}

impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(num) => num.fmt(f),
            Self::Name(name) => name.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("these words are not a destination")]
    Usage,
    #[error("digipeaters need a port")]
    PathWithoutPort,
    #[error("{0}")]
    Malformed(String),
}

fn malformed(what: impl Into<String>) -> Refused {
    Refused::Malformed(what.into())
}

const PORT_OR_X121: &str = "a port (1-65535) or an X.121 address (10 digits)";
const PORT_ALONE: &str = "a port (1-65535)";

fn port(first: &str, mut rest: &str, numbers: &str) -> Result<Option<Port>, Refused> {
    if first.bytes().all(|b| b.is_ascii_digit()) {
        return match first.parse::<port::Num>() {
            Ok(num) if first.len() < rose::DIGITS => Ok(Some(Port::Number(num))),
            _ => Err(malformed(format!("{first} is not {numbers}"))),
        };
    }
    if first.eq_ignore_ascii_case("via") {
        return Err(Refused::Usage);
    }
    match next_word(&mut rest) {
        Some(second) if !second.eq_ignore_ascii_case("via") => first
            .parse::<port::Name>()
            .map(|name| Some(Port::Name(name)))
            .map_err(|e| malformed(format!("bad port '{first}': {e}"))),
        _ => Ok(None),
    }
}

fn address(input: &mut &str) -> Result<station::Id, Refused> {
    station_id(next_word(input).ok_or(Refused::Usage)?)
}

fn station_id(raw: &str) -> Result<station::Id, Refused> {
    if raw.eq_ignore_ascii_case("via") {
        return Err(Refused::Usage);
    }
    raw.parse::<station::Id>().map_err(|e| malformed(format!("bad address '{raw}': {e}")))
}

fn digipeaters(input: &mut &str) -> Result<Vec<station::Id>, Refused> {
    match next_word(input) {
        None => Ok(Vec::new()),
        Some(word) if word.eq_ignore_ascii_case("via") => {
            let via: Vec<station::Id> = digis
                .parse_next(input)
                .map_err(|_| Refused::Usage)?
                .into_iter()
                .map(station_id)
                .collect::<Result<_, _>>()?;
            if via.is_empty() {
                return Err(Refused::Usage);
            }
            Ok(via)
        }
        Some(_) => Err(Refused::Usage),
    }
}

impl Target {
    /// Parse the text after CONNECT.
    pub fn parse(text: &str) -> Result<Self, Refused> {
        let mut input = text.trim_ascii();
        let first = word.parse_next(&mut input).map_err(|_| Refused::Usage)?;
        if let Some(address) = first.strip_prefix('*') {
            if address.is_empty() || !input.trim().is_empty() {
                return Err(Refused::Usage);
            }
            return Ok(Self::Flexnet { dst: station_id(address)? });
        }
        if let Ok(dst) = first.parse::<rose::Address>() {
            let called = next_word(&mut input).map(station_id).transpose()?;
            if !input.trim().is_empty() {
                return Err(Refused::Usage);
            }
            return Ok(Self::Rose { dst, called });
        }
        let Some(port) = port(first, input, PORT_OR_X121)? else {
            let dst = station_id(first)?;
            if next_word(&mut input).is_some() {
                return Err(Refused::PathWithoutPort);
            }
            return Ok(Self::Netrom { dst });
        };
        let dst = address(&mut input)?;
        let via = digipeaters(&mut input)?;
        Ok(Self::Ax25 { port: Some(port), dst, via })
    }

    pub fn parse_ax25(text: &str) -> Result<Self, Refused> {
        let mut input = text.trim_ascii();
        let first = word.parse_next(&mut input).map_err(|_| Refused::Usage)?;
        let port = port(first, input, PORT_ALONE)?;
        let dst = match port {
            Some(_) => address(&mut input)?,
            None => station_id(first)?,
        };
        let via = digipeaters(&mut input)?;
        Ok(Self::Ax25 { port, dst, via })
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

    fn numbered(num: u16) -> Port {
        Port::Number(port::Num::new(num).unwrap())
    }

    fn named(name: &str) -> Port {
        Port::Name(name.parse().unwrap())
    }

    fn refused(what: &str) -> Result<Target, Refused> {
        Err(Refused::Malformed(what.to_owned()))
    }

    #[test]
    fn an_address_is_a_netrom_circuit() {
        assert_eq!(Target::parse("VK2DOT").unwrap(), Target::Netrom { dst: id("VK2DOT") });
        assert_eq!(Target::parse("vk2dot-2").unwrap(), Target::Netrom { dst: id("VK2DOT-2") });
        assert_eq!(Target::parse("VK2DOT VIA N1ABC"), Err(Refused::PathWithoutPort));
        assert_eq!(
            Target::parse("VK2DOT-651001"),
            refused("bad address 'VK2DOT-651001': invalid SSID format: 651001")
        );
        let why = "V!".parse::<station::Id>().unwrap_err();
        assert_eq!(Target::parse("V!"), refused(&format!("bad address 'V!': {why}")));
    }

    #[test]
    fn a_port_and_an_address_are_an_ax25_link_with_its_digipeaters() {
        assert_eq!(
            Target::parse("1 VK2DOT").unwrap(),
            Target::Ax25 { port: Some(numbered(1)), dst: id("VK2DOT"), via: vec![] }
        );
        assert_eq!(
            Target::parse("2 VK2DOT via N1ABC,N2ABC N3ABC").unwrap(),
            Target::Ax25 {
                port: Some(numbered(2)),
                dst: id("VK2DOT"),
                via: vec![id("N1ABC"), id("N2ABC"), id("N3ABC")]
            }
        );
        assert_eq!(
            Target::parse("1 W1VIA").unwrap(),
            Target::Ax25 { port: Some(numbered(1)), dst: id("W1VIA"), via: vec![] },
            "an address with VIA in it is an address"
        );
        for words in ["", "1", "1 VK2DOT VIA", "1 VK2DOT N1ABC"] {
            assert_eq!(Target::parse(words), Err(Refused::Usage), "{words}");
        }
        assert_eq!(
            Target::parse("70000 N0CALL"),
            refused("70000 is not a port (1-65535) or an X.121 address (10 digits)")
        );
        assert_eq!(
            Target::parse("20436510011"),
            refused("20436510011 is not a port (1-65535) or an X.121 address (10 digits)")
        );
    }

    #[test]
    fn a_port_is_given_by_its_name_as_well() {
        assert_eq!(
            Target::parse("vhf0 brock").unwrap(),
            Target::Ax25 { port: Some(named("vhf0")), dst: id("BROCK"), via: vec![] }
        );
        assert_eq!(
            Target::parse("vhf0 W1AW VIA RELAY,N1ABC").unwrap(),
            Target::Ax25 {
                port: Some(named("vhf0")),
                dst: id("W1AW"),
                via: vec![id("RELAY"), id("N1ABC")]
            }
        );
        assert_eq!(Target::parse("vhf0 W1AW RELAY"), Err(Refused::Usage));
        assert_eq!(Target::parse("VIA RELAY"), Err(Refused::Usage));
        assert_eq!(
            Target::parse("vhf.1 W1AW"),
            refused(
                "bad port 'vhf.1': \
                 a port name has a character outside A-Z, a-z, 0-9, - and _: '.'"
            )
        );
    }

    #[test]
    fn a_star_before_an_address_is_a_call_through_flexnet() {
        assert_eq!(Target::parse("*DB0FHN-3").unwrap(), Target::Flexnet { dst: id("DB0FHN-3") });
        assert_eq!(Target::parse("*db0fhn").unwrap(), Target::Flexnet { dst: id("DB0FHN") });
        let why = "DB0FHN-16".parse::<station::Id>().unwrap_err();
        assert_eq!(
            Target::parse("*DB0FHN-16"),
            refused(&format!("bad address 'DB0FHN-16': {why}"))
        );
        for words in ["*", "* DB0FHN", "*DB0FHN VIA RELAY"] {
            assert_eq!(Target::parse(words), Err(Refused::Usage), "{words}");
        }
    }

    #[test]
    fn ac_reads_the_ax25_call_that_connect_reads() {
        assert_eq!(
            Target::parse_ax25("2 W1AW via N1ABC,N2ABC").unwrap(),
            Target::Ax25 {
                port: Some(numbered(2)),
                dst: id("W1AW"),
                via: vec![id("N1ABC"), id("N2ABC")]
            }
        );
        assert_eq!(
            Target::parse_ax25("1 w1aw-3").unwrap(),
            Target::Ax25 { port: Some(numbered(1)), dst: id("W1AW-3"), via: vec![] }
        );
    }

    #[test]
    fn ac_takes_a_port_by_its_name() {
        assert_eq!(
            Target::parse_ax25("vhf0 BROCK").unwrap(),
            Target::Ax25 { port: Some(named("vhf0")), dst: id("BROCK"), via: vec![] }
        );
        assert_eq!(
            Target::parse_ax25("vhf0 W1AW VIA RELAY").unwrap(),
            Target::Ax25 { port: Some(named("vhf0")), dst: id("W1AW"), via: vec![id("RELAY")] }
        );
        assert_eq!(
            Target::parse_ax25("f6bvp F6BVP-11").unwrap(),
            Target::Ax25 { port: Some(named("f6bvp")), dst: id("F6BVP-11"), via: vec![] },
            "a port's name may also be a callsign"
        );
    }

    #[test]
    fn ac_may_leave_out_the_port() {
        assert_eq!(
            Target::parse_ax25("W1AW").unwrap(),
            Target::Ax25 { port: None, dst: id("W1AW"), via: vec![] }
        );
        assert_eq!(
            Target::parse_ax25("W1AW VIA RELAY").unwrap(),
            Target::Ax25 { port: None, dst: id("W1AW"), via: vec![id("RELAY")] }
        );
    }

    #[test]
    fn ac_refuses_an_x121_address_and_a_call_it_cannot_read() {
        assert_eq!(
            Target::parse_ax25("2043651001 W1AW"),
            refused("2043651001 is not a port (1-65535)")
        );
        for words in ["", "2", "2 W1AW VIA", "VIA", "VIA RELAY", "vhf0 W1AW RELAY"] {
            assert_eq!(Target::parse_ax25(words), Err(Refused::Usage), "{words}");
        }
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
        for words in ["2043651001 VIA N1CALL", "0000000001 N0CALL N1CALL"] {
            assert_eq!(Target::parse(words), Err(Refused::Usage), "{words}");
        }
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn id() -> impl Strategy<Value = station::Id> {
            any::<station::Id>().prop_filter("VIA is a keyword", |id| id.to_string() != "VIA")
        }

        fn not_a_number() -> impl Strategy<Value = station::Id> {
            id().prop_filter("digits alone are a port", |dst| {
                !dst.to_string().bytes().all(|b| b.is_ascii_digit())
            })
        }

        fn port() -> impl Strategy<Value = Port> {
            prop_oneof![
                (1u16..).prop_map(|num| Port::Number(port::Num::new(num).unwrap())),
                "[A-Za-z0-9_-]{1,32}"
                    .prop_filter("digits are a port's number or an X.121 address", |name| {
                        !name.bytes().all(|b| b.is_ascii_digit())
                            && name.parse::<rose::Address>().is_err()
                    })
                    .prop_map(|name| Port::Name(name.parse().unwrap())),
            ]
        }

        fn ax25_with_a_port() -> impl Strategy<Value = Target> {
            (port(), id(), proptest::collection::vec(id(), 0..4))
                .prop_map(|(port, dst, via)| Target::Ax25 { port: Some(port), dst, via })
        }

        fn target() -> impl Strategy<Value = Target> {
            prop_oneof![
                not_a_number().prop_map(|dst| Target::Netrom { dst }),
                id().prop_map(|dst| Target::Flexnet { dst }),
                ax25_with_a_port(),
                ("[0-9]{10}", proptest::option::of(id())).prop_map(|(dst, called)| Target::Rose {
                    dst: dst.parse::<rose::Address>().unwrap(),
                    called,
                }),
            ]
        }

        fn ax25_without_a_port() -> impl Strategy<Value = Target> {
            (not_a_number(), proptest::collection::vec(id(), 0..4))
                .prop_map(|(dst, via)| Target::Ax25 { port: None, dst, via })
        }

        fn typed(target: &Target) -> String {
            match target {
                Target::Netrom { dst } => dst.to_string(),
                Target::Flexnet { dst } => format!("*{dst}"),
                Target::Ax25 { port, dst, via } => {
                    let port = port.as_ref().map(|port| format!("{port} ")).unwrap_or_default();
                    let via: Vec<String> = via.iter().map(ToString::to_string).collect();
                    let path = if via.is_empty() {
                        String::new()
                    } else {
                        format!(" VIA {}", via.join(","))
                    };
                    format!("{port}{dst}{path}")
                }
                Target::Rose { dst, called: None } => dst.to_string(),
                Target::Rose { dst, called: Some(called) } => format!("{dst} {called}"),
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_target_reads_back_as_it_is_typed(target in target()) {
                prop_assert_eq!(Target::parse(&typed(&target)), Ok(target));
            }

            #[test]
            fn an_ax25_call_reads_back_as_ac_was_given_it(
                target in prop_oneof![ax25_with_a_port(), ax25_without_a_port()]
            ) {
                prop_assert_eq!(
                    Target::parse_ax25(&typed(&target)),
                    Ok(target)
                );
            }

            #[test]
            fn any_text_is_a_target_or_is_refused(text in any::<String>(), words in "([0-9A-Za-z,-]{1,10} ?){0,6}") {
                let _ = Target::parse(&text);
                let _ = Target::parse(&words);
                let _ = Target::parse_ax25(&text);
                let _ = Target::parse_ax25(&words);
            }
        }
    }
}
