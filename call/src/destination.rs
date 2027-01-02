// SPDX-License-Identifier: ISC

use urf::packet::Handle;
use urf::port;
use urf::transport::target::{self, Target};
use urf::transport::{Called, in_order};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum NotCalled {
    #[error("there is no port {port}; packetd has {offered}")]
    NoPort { port: target::Port, offered: String },
    #[error("{0}")]
    NoRoute(String),
}

pub(crate) fn parse(words: &[String]) -> Result<Target, String> {
    let words = words.join(" ");
    Target::parse(&words).map_err(|refused| match refused {
        target::Refused::Usage => format!(
            "\"{words}\" is not a destination: write ADDRESS, PORT ADDRESS [via DIGIPEATER...], \
             or X121 [ADDRESS]"
        ),
        target::Refused::PathWithoutPort => {
            "digipeaters need a port: PORT ADDRESS via DIGIPEATER...".to_owned()
        }
        target::Refused::Malformed(what) => what,
    })
}

pub(crate) async fn resolve(target: Target, packetd: &Handle) -> Result<Called, NotCalled> {
    let failed = |why: urf::packet::Error| NotCalled::NoRoute(why.to_string());
    Ok(match target {
        Target::Netrom { dst } => Called::Netrom { dst },
        Target::Rose { dst, called } => Called::Rose { dst, called },
        Target::Ax25 { port: None, dst, via } => Called::Ax25 { port: None, dst, via },
        Target::Ax25 { port: Some(port), dst, via } => {
            let offered = packetd.ports().await.map_err(failed)?;
            let ports = in_order(offered.into_iter().map(|port| port.name));
            let Some(name) = port.find(&ports) else {
                let offered: Vec<&str> = ports.values().map(|port| port.name.as_str()).collect();
                return Err(NotCalled::NoPort { port, offered: offered.join(", ") });
            };
            Called::Ax25 { port: Some(name.clone()), dst, via }
        }
        Target::Flexnet { dst } => {
            let routes = packetd.routes().await.map_err(failed)?;
            let known = routes.flexnet.iter().any(|known| known.addresses.contains(dst));
            known
                .then(|| Called::Ax25 { port: None, dst, via: Vec::new() })
                .ok_or_else(|| NotCalled::NoRoute(format!("FlexNet has no route to {dst}")))?
        }
    })
}

pub(crate) fn far_end(called: &Called) -> String {
    match called {
        Called::Ax25 { dst, .. } => dst.to_string(),
        Called::Netrom { .. } | Called::Rose { .. } => called.to_string(),
    }
}

pub(crate) fn port_asked_for(called: &Called) -> Option<&port::Name> {
    match called {
        Called::Ax25 { port, .. } => port.as_ref(),
        Called::Netrom { .. } | Called::Rose { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(words: &[&str]) -> String {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        parse(&words).unwrap_err()
    }

    #[test]
    fn words_that_are_no_destination_are_refused_with_the_forms_that_are() {
        assert_eq!(
            refused(&["vhf", "KZ2X-7", "N7LEM"]),
            "\"vhf KZ2X-7 N7LEM\" is not a destination: write ADDRESS, \
             PORT ADDRESS [via DIGIPEATER...], or X121 [ADDRESS]"
        );
        assert_eq!(
            refused(&["KZ2X-7", "via", "N7LEM"]),
            "digipeaters need a port: PORT ADDRESS via DIGIPEATER..."
        );
        assert_eq!(
            refused(&["KZ2X-651001"]),
            "bad address 'KZ2X-651001': invalid SSID format: 651001"
        );
    }
}
