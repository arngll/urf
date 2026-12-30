// SPDX-License-Identifier: ISC

//! Parses the text after CONNECT into a destination.  A callsign alone is a
//! NET/ROM circuit, which packetd routes.  A port and a callsign, with
//! digipeaters after VIA, is an AX.25 link.  Ten digits, with or without a
//! callsign after them, is a ROSE circuit.

use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::definitions::Diagnostic;
use crate::definitions::Value;
use crate::session::mode::Next;
use bstr::BString;
use std::collections::BTreeMap;
use std::fmt;
use urf::port;
use urf::rose;
use urf::station;
use urf::transport;
use urf::transport::Called;
use urf_mail::octets;
use winnow::ascii::multispace1;
use winnow::combinator::{delimited, preceded, separated};
use winnow::prelude::*;
use winnow::token::{take_till, take_while};

/// The usage line shown when CONNECT cannot parse its arguments.
pub(crate) const USAGE: &str =
    "C[ONNECT] address | *address | port address [VIA digi,...] | x121 [address]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Netrom { dst: station::Id },
    Ax25 { port: Option<Port>, dst: station::Id, via: Vec<station::Id> },
    Rose { dst: rose::Address, called: Option<station::Id> },
    Flexnet { dst: station::Id },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Port {
    Number(port::Num),
    Name(port::Name),
}

impl Port {
    fn find<'a>(&self, ports: &'a BTreeMap<port::Num, transport::Port>) -> Option<&'a port::Name> {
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

struct Syntax {
    verb: &'static str,
    usage: &'static str,
    numbers: &'static str,
}

const CONNECT: Syntax = Syntax {
    verb: "CONNECT",
    usage: USAGE,
    numbers: "a port (1-65535) or an X.121 address (10 digits)",
};
const AC: Syntax =
    Syntax { verb: "AC", usage: "AC [port] address [VIA digi,...]", numbers: "a port (1-65535)" };

impl Syntax {
    fn usage(&self) -> Diagnostic {
        Diagnostic::Usage(self.usage.to_owned())
    }

    fn malformed(&self, what: impl Into<BString>) -> Diagnostic {
        Diagnostic::Malformed { verb: self.verb.to_owned(), what: what.into() }
    }

    fn utf8<'a>(&self, text: &'a [u8]) -> Result<&'a str, Diagnostic> {
        std::str::from_utf8(text)
            .map_err(|_| self.malformed(octets::between("bad address '", text, "'")))
    }

    fn port(&self, first: &str, mut rest: &str) -> Result<Option<Port>, Diagnostic> {
        if first.bytes().all(|b| b.is_ascii_digit()) {
            return match first.parse::<port::Num>() {
                Ok(num) if first.len() < rose::DIGITS => Ok(Some(Port::Number(num))),
                _ => Err(self.malformed(format!("{first} is not {}", self.numbers))),
            };
        }
        if first.eq_ignore_ascii_case("via") {
            return Err(self.usage());
        }
        match next_word(&mut rest) {
            Some(second) if !second.eq_ignore_ascii_case("via") => first
                .parse::<port::Name>()
                .map(|name| Some(Port::Name(name)))
                .map_err(|e| self.malformed(format!("bad port '{first}': {e}"))),
            _ => Ok(None),
        }
    }

    fn address(&self, input: &mut &str) -> Result<station::Id, Diagnostic> {
        let raw = next_word(input).ok_or_else(|| self.usage())?;
        self.station_id(raw)
    }

    fn station_id(&self, raw: &str) -> Result<station::Id, Diagnostic> {
        if raw.eq_ignore_ascii_case("via") {
            return Err(self.usage());
        }
        raw.parse::<station::Id>().map_err(|e| self.malformed(format!("bad address '{raw}': {e}")))
    }

    fn digipeaters(&self, input: &mut &str) -> Result<Vec<station::Id>, Diagnostic> {
        match next_word(input) {
            None => Ok(Vec::new()),
            Some(word) if word.eq_ignore_ascii_case("via") => {
                let via: Vec<station::Id> = digis
                    .parse_next(input)
                    .map_err(|_| self.usage())?
                    .into_iter()
                    .map(|raw| self.station_id(raw))
                    .collect::<Result<_, _>>()?;
                if via.is_empty() {
                    return Err(self.usage());
                }
                Ok(via)
            }
            Some(_) => Err(self.usage()),
        }
    }
}

impl Target {
    /// Parse the text after CONNECT.
    pub(crate) fn parse(text: impl AsRef<[u8]>) -> Result<Self, Diagnostic> {
        let mut input = CONNECT.utf8(text.as_ref().trim_ascii())?;
        let first = word.parse_next(&mut input).map_err(|_| CONNECT.usage())?;
        if let Some(address) = first.strip_prefix('*') {
            if address.is_empty() || !input.trim().is_empty() {
                return Err(CONNECT.usage());
            }
            return Ok(Self::Flexnet { dst: CONNECT.station_id(address)? });
        }
        if let Ok(dst) = first.parse::<rose::Address>() {
            let called = next_word(&mut input).map(|raw| CONNECT.station_id(raw)).transpose()?;
            if !input.trim().is_empty() {
                return Err(CONNECT.usage());
            }
            return Ok(Self::Rose { dst, called });
        }
        let Some(port) = CONNECT.port(first, input)? else {
            let dst = CONNECT.station_id(first)?;
            if next_word(&mut input).is_some() {
                return Err(CONNECT.malformed(
                    "digipeaters need a port: CONNECT port address VIA digi,...".to_owned(),
                ));
            }
            return Ok(Self::Netrom { dst });
        };
        let dst = CONNECT.address(&mut input)?;
        let via = CONNECT.digipeaters(&mut input)?;
        Ok(Self::Ax25 { port: Some(port), dst, via })
    }

    pub(crate) fn parse_ax25(text: impl AsRef<[u8]>) -> Result<Self, Diagnostic> {
        let mut input = AC.utf8(text.as_ref().trim_ascii())?;
        let first = word.parse_next(&mut input).map_err(|_| AC.usage())?;
        let port = AC.port(first, input)?;
        let dst = match port {
            Some(_) => AC.address(&mut input)?,
            None => AC.station_id(first)?,
        };
        let via = AC.digipeaters(&mut input)?;
        Ok(Self::Ax25 { port, dst, via })
    }

    pub(crate) async fn call(
        self,
        verb: &str,
        packet: &urf::packetd::Protocol,
        config: &urf_config::Config,
    ) -> Evaluated {
        let called = match self {
            // A call to an address that this station answers goes
            // over packetd's loopback, so the call names no
            // port.  A NET/ROM circuit would not work, because
            // packetd offers one only to a NET/ROM listener, and
            // most of the station's services listen on AX.25.
            Self::Netrom { dst } if answers_here(config, &dst) => {
                Called::Ax25 { port: None, dst, via: Vec::new() }
            }
            Self::Netrom { dst } => Called::Netrom { dst },
            Self::Ax25 { port: None, dst, via } => Called::Ax25 { port: None, dst, via },
            Self::Ax25 { port: Some(port), dst, via } => {
                let ports = packet.ports();
                let Some(name) = port.find(&ports) else {
                    return Evaluated::text(format!("*** {verb}: there is no port {port}\n"));
                };
                Called::Ax25 { port: Some(name.to_owned()), dst, via }
            }
            Self::Rose { dst, called } => Called::Rose { dst, called },
            Self::Flexnet { .. } if config.flexnet.is_none() => {
                return Evaluated::text(format!("*** {verb}: this station does not do FlexNet\n"));
            }
            Self::Flexnet { dst } => {
                let destinations = match packet.networks().await {
                    Ok(networks) => networks.routes.flexnet,
                    Err(why) => return Evaluated::text(format!("*** {verb}: {why}\n")),
                };
                if !destinations.iter().any(|known| known.addresses.contains(dst)) {
                    return Evaluated::text(format!("*** {verb}: FlexNet has no route to {dst}\n"));
                }
                Called::Ax25 { port: None, dst, via: Vec::new() }
            }
        };
        Evaluated {
            value: Some(Value::Text(format!("Connecting to {called}...\n").into())),
            control: Control::Transition(Next::Call(called)),
        }
    }
}

/// Whether this station answers calls to `dst`, which may be the address of
/// one of its services or of the node itself.
///
/// A call to such an address goes over packetd's loopback, not over the air
/// or to the router.
fn answers_here(config: &urf_config::Config, dst: &station::Id) -> bool {
    urf_config::destinations::Destinations::from_config(config)
        .is_ok_and(|answering| answering.answers_at(dst))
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
            "*** Usage: C[ONNECT] address | *address | port address [VIA digi,...] | x121 [address]"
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
            Target::parse("V!").unwrap_err().to_bstring(),
            format!("*** CONNECT: bad address 'V!': {}", "V!".parse::<station::Id>().unwrap_err())
        );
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
    fn a_port_is_given_to_connect_by_its_name_as_well() {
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
        assert_eq!(
            Target::parse("vhf0 W1AW RELAY").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
        assert_eq!(
            Target::parse("VIA RELAY").unwrap_err().to_bstring(),
            format!("*** Usage: {USAGE}")
        );
    }

    #[test]
    fn a_word_that_cannot_name_a_port_is_refused_with_the_reason() {
        assert_eq!(
            Target::parse("vhf.1 W1AW").unwrap_err().to_bstring(),
            "*** CONNECT: bad port 'vhf.1': \
             a port name has a character outside A-Z, a-z, 0-9, - and _: '.'"
        );
        assert_eq!(
            Target::parse_ax25("vhf.1 W1AW").unwrap_err().to_bstring(),
            "*** AC: bad port 'vhf.1': \
             a port name has a character outside A-Z, a-z, 0-9, - and _: '.'"
        );
        assert_eq!(
            Target::parse_ax25("A2345678901234567890123456789012x W1AW").unwrap_err().to_bstring(),
            "*** AC: bad port 'A2345678901234567890123456789012x': \
             a port name is longer than 32 characters: A2345678901234567890123456789012x"
        );
    }

    #[test]
    fn a_star_before_an_address_is_a_call_through_flexnet() {
        assert_eq!(Target::parse("*DB0FHN-3").unwrap(), Target::Flexnet { dst: id("DB0FHN-3") });
        assert_eq!(Target::parse("*db0fhn").unwrap(), Target::Flexnet { dst: id("DB0FHN") });
        assert_eq!(
            Target::parse("*DB0FHN-16").unwrap_err().to_bstring(),
            format!(
                "*** CONNECT: bad address 'DB0FHN-16': {}",
                "DB0FHN-16".parse::<station::Id>().unwrap_err()
            )
        );
    }

    #[test]
    fn a_star_takes_one_address_and_nothing_after_it() {
        let usage = format!("*** Usage: {USAGE}");
        assert_eq!(Target::parse("*").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse("* DB0FHN").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse("*DB0FHN VIA RELAY").unwrap_err().to_bstring(), usage);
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
    fn ac_says_its_own_usage_for_a_call_it_cannot_read() {
        let usage = "*** Usage: AC [port] address [VIA digi,...]";
        assert_eq!(Target::parse_ax25("").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse_ax25("2").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse_ax25("2 W1AW VIA").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse_ax25("VIA").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse_ax25("VIA RELAY").unwrap_err().to_bstring(), usage);
        assert_eq!(Target::parse_ax25("vhf0 W1AW RELAY").unwrap_err().to_bstring(), usage);
    }

    #[test]
    fn ac_names_the_word_that_is_not_a_port_or_an_address() {
        assert_eq!(
            Target::parse_ax25("70000 W1AW").unwrap_err().to_bstring(),
            "*** AC: 70000 is not a port (1-65535)"
        );
        assert_eq!(
            Target::parse_ax25("2043651001 W1AW").unwrap_err().to_bstring(),
            "*** AC: 2043651001 is not a port (1-65535)"
        );
        assert_eq!(
            Target::parse_ax25("2 VK2DOT-651001").unwrap_err().to_bstring(),
            "*** AC: bad address 'VK2DOT-651001': invalid SSID format: 651001"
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
                prop_assert_eq!(Target::parse(typed(&target)).map_err(|e| e.to_bstring()), Ok(target));
            }

            #[test]
            fn an_ax25_call_reads_back_as_ac_was_given_it(
                target in prop_oneof![ax25_with_a_port(), ax25_without_a_port()]
            ) {
                prop_assert_eq!(
                    Target::parse_ax25(typed(&target)).map_err(|e| e.to_bstring()),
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
