// SPDX-License-Identifier: ISC

use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::definitions::Diagnostic;
use crate::definitions::Value;
use crate::session::mode::Next;
use bstr::BString;
use urf::station;
use urf::transport::Called;
use urf::transport::target::{Refused, Target};
use urf_mail::octets;

/// The usage line shown when CONNECT cannot parse its arguments.
pub(crate) const USAGE: &str =
    "C[ONNECT] address | *address | port address [VIA digi,...] | x121 [address]";

struct Syntax {
    verb: &'static str,
    usage: &'static str,
}

const CONNECT: Syntax = Syntax { verb: "CONNECT", usage: USAGE };
const AC: Syntax = Syntax { verb: "AC", usage: "AC [port] address [VIA digi,...]" };

impl Syntax {
    fn malformed(&self, what: impl Into<BString>) -> Diagnostic {
        Diagnostic::Malformed { verb: self.verb.to_owned(), what: what.into() }
    }

    fn utf8<'a>(&self, text: &'a [u8]) -> Result<&'a str, Diagnostic> {
        std::str::from_utf8(text)
            .map_err(|_| self.malformed(octets::between("bad address '", text, "'")))
    }

    fn refused(&self, why: Refused) -> Diagnostic {
        match why {
            Refused::Usage => Diagnostic::Usage(self.usage.to_owned()),
            Refused::PathWithoutPort => self.malformed(format!(
                "digipeaters need a port: {} port address VIA digi,...",
                self.verb
            )),
            Refused::Malformed(what) => self.malformed(what),
        }
    }
}

/// Parse the text after CONNECT.
pub(crate) fn connect(text: impl AsRef<[u8]>) -> Result<Target, Diagnostic> {
    let text = CONNECT.utf8(text.as_ref().trim_ascii())?;
    Target::parse(text).map_err(|why| CONNECT.refused(why))
}

pub(crate) fn ac(text: impl AsRef<[u8]>) -> Result<Target, Diagnostic> {
    let text = AC.utf8(text.as_ref().trim_ascii())?;
    Target::parse_ax25(text).map_err(|why| AC.refused(why))
}

pub(crate) async fn call(
    target: Target,
    verb: &str,
    packet: &urf::packetd::Protocol,
    config: &urf_config::Config,
) -> Evaluated {
    let called = match target {
        // A call to an address that this station answers goes
        // over packetd's loopback, so the call names no
        // port.  A NET/ROM circuit would not work, because
        // packetd offers one only to a NET/ROM listener, and
        // most of the station's services listen on AX.25.
        Target::Netrom { dst } if answers_here(config, &dst) => {
            Called::Ax25 { port: None, dst, via: Vec::new() }
        }
        Target::Netrom { dst } => Called::Netrom { dst },
        Target::Ax25 { port: None, dst, via } => Called::Ax25 { port: None, dst, via },
        Target::Ax25 { port: Some(port), dst, via } => {
            let ports = packet.ports();
            let Some(name) = port.find(&ports) else {
                return Evaluated::text(format!("*** {verb}: there is no port {port}\n"));
            };
            Called::Ax25 { port: Some(name.to_owned()), dst, via }
        }
        Target::Rose { dst, called } => Called::Rose { dst, called },
        Target::Flexnet { .. } if config.flexnet.is_none() => {
            return Evaluated::text(format!("*** {verb}: this station does not do FlexNet\n"));
        }
        Target::Flexnet { dst } => {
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

/// Whether this station answers calls to `dst`, which may be the address of
/// one of its services or of the node itself.
///
/// A call to such an address goes over packetd's loopback, not over the air
/// or to the router.
fn answers_here(config: &urf_config::Config, dst: &station::Id) -> bool {
    urf_config::destinations::Destinations::from_config(config)
        .is_ok_and(|answering| answering.answers_at(dst))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> BString {
        connect(text).unwrap_err().to_bstring()
    }

    fn ac_refused(text: &str) -> BString {
        ac(text).unwrap_err().to_bstring()
    }

    #[test]
    fn what_the_operator_typed_is_named_whole_when_it_is_not_a_target() {
        assert_eq!(
            refused("VK2DOT-651001"),
            "*** CONNECT: bad address 'VK2DOT-651001': invalid SSID format: 651001"
        );
    }

    #[test]
    fn octets_that_are_not_text_are_shown_as_they_were_typed() {
        assert_eq!(
            connect(b"VK2\xffDOT").unwrap_err().to_bstring(),
            BString::from(&b"*** CONNECT: bad address 'VK2\xffDOT'"[..])
        );
    }

    #[test]
    fn the_usage_line_says_what_follows_connect() {
        assert_eq!(
            refused(""),
            "*** Usage: C[ONNECT] address | *address | port address [VIA digi,...] | x121 [address]"
        );
    }

    #[test]
    fn digipeaters_without_a_port_are_refused_with_the_form_that_has_one() {
        assert_eq!(
            refused("VK2DOT VIA N1ABC"),
            "*** CONNECT: digipeaters need a port: CONNECT port address VIA digi,..."
        );
    }

    #[test]
    fn a_number_that_is_no_port_is_refused_by_each_command_in_its_own_words() {
        assert_eq!(
            refused("70000 N0CALL"),
            "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)"
        );
        assert_eq!(ac_refused("70000 W1AW"), "*** AC: 70000 is not a port (1-65535)");
        assert_eq!(ac_refused("2043651001 W1AW"), "*** AC: 2043651001 is not a port (1-65535)");
    }

    #[test]
    fn a_word_that_cannot_name_a_port_is_refused_with_the_reason() {
        assert_eq!(
            connect("vhf.1 W1AW").unwrap_err().to_bstring(),
            "*** CONNECT: bad port 'vhf.1': \
             a port name has a character outside A-Z, a-z, 0-9, - and _: '.'"
        );
        assert_eq!(
            ac("vhf.1 W1AW").unwrap_err().to_bstring(),
            "*** AC: bad port 'vhf.1': \
             a port name has a character outside A-Z, a-z, 0-9, - and _: '.'"
        );
        assert_eq!(
            ac("A2345678901234567890123456789012x W1AW").unwrap_err().to_bstring(),
            "*** AC: bad port 'A2345678901234567890123456789012x': \
             a port name is longer than 32 characters: A2345678901234567890123456789012x"
        );
    }

    #[test]
    fn a_call_that_cannot_be_read_is_answered_with_the_usage_of_the_command() {
        let usage = format!("*** Usage: {USAGE}");
        for text in ["1", "1 VK2DOT VIA", "1 VK2DOT N1ABC", "VIA RELAY", "*", "* DB0FHN"] {
            assert_eq!(refused(text), usage, "{text}");
        }
        assert_eq!(refused("2043651001 VIA N1CALL"), usage);
        assert_eq!(refused("0000000001 N0CALL N1CALL"), usage);
        let usage = "*** Usage: AC [port] address [VIA digi,...]";
        for text in ["", "2", "2 W1AW VIA", "VIA", "VIA RELAY", "vhf0 W1AW RELAY"] {
            assert_eq!(ac_refused(text), usage, "{text}");
        }
    }
}
