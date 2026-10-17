// SPDX-License-Identifier: ISC

//! Service types for the unified service hierarchy.
//!
//! Design: [services-config](/docs/stationd/design/services-config.md)
//!
//! Every service declares where it is reachable.  Internet services
//! (telnet, ssh, http, etc.) hold [`TcpBinding`] entries directly.
//! Radio-reachable services (spawn, agw) hold [`Address`] entries
//! which can be TCP, AX.25, or NET/ROM.

use std::ffi::OsString;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::types::netrom;
use crate::types::{port, station};

// Re-export parent module types used in ServicesConfig.
use super::{ChatConfig, FingerConfig, HttpConfig, SshConfig, TelnetConfig, Transmit};

/// A resolved TCP binding, optionally with TLS.
///
/// Host and port from the KDL config are resolved at parse time via
/// `getaddrinfo`; this struct holds the resolved [`SocketAddr`].
///
/// ```
/// use std::net::SocketAddr;
/// use urf::config::services::TcpBinding;
///
/// let binding = TcpBinding {
///     addr: "127.0.0.1:8010".parse().unwrap(),
///     tls: None,
/// };
/// assert_eq!(binding.addr.port(), 8010);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpBinding {
    /// Resolved socket address.
    pub addr: SocketAddr,
    /// Per-binding TLS configuration, if any.
    pub tls: Option<Tls>,
}

impl TcpBinding {
    /// Create a plaintext binding on all interfaces for the given port.
    pub fn any(port: u16) -> Self {
        Self { addr: SocketAddr::from(([0, 0, 0, 0], port)), tls: None }
    }
}

/// The TCP bindings of a service: one at least, since a service with
/// nothing to listen on is not a service.  Parsed, not checked: the
/// parser refuses an empty list, so the first binding is always
/// there to be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bindings(Vec<TcpBinding>);

impl Bindings {
    /// These bindings, when there is at least one.
    pub fn new(bindings: Vec<TcpBinding>) -> Option<Self> {
        (!bindings.is_empty()).then_some(Self(bindings))
    }

    /// One binding.
    pub(crate) fn one(binding: TcpBinding) -> Self {
        Self(vec![binding])
    }
}

impl std::ops::Deref for Bindings {
    type Target = [TcpBinding];

    fn deref(&self) -> &[TcpBinding] {
        &self.0
    }
}

impl TryFrom<Vec<TcpBinding>> for Bindings {
    type Error = NoBindings;

    fn try_from(bindings: Vec<TcpBinding>) -> Result<Self, NoBindings> {
        Self::new(bindings).ok_or(NoBindings)
    }
}

/// A service with nothing to listen on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a service needs at least one tcp binding")]
pub struct NoBindings;

/// Per-binding TLS configuration.
///
/// Each TCP binding can have its own certificate and key, replacing
/// the global `TlsConfig`.
///
/// ```
/// use urf::config::services::TlsConfig;
///
/// let tls = TlsConfig {
///     cert: "/etc/ubbnode/cert.pem".into(),
///     key: "/etc/ubbnode/key.pem".into(),
/// };
/// assert!(tls.cert.ends_with("cert.pem"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsConfig {
    /// Path to PEM-encoded certificate chain.
    pub cert: PathBuf,
    /// Path to PEM-encoded private key.
    pub key: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    Station,
    Own(TlsConfig),
}

/// A multi-transport address binding.
///
/// Used by services reachable via AX.25, NET/ROM, and/or TCP
/// (e.g., spawn services and the AGW emulator).
///
/// ```
/// use urf::config::services::{Address, Ports, TcpBinding};
/// use urf::types::{netrom, station};
///
/// let addrs = vec![
///     Address::Ax25 { id: station::Id::parse("N7LEM-3").unwrap(), ports: Ports::Every },
///     Address::Tcp(TcpBinding {
///         addr: "127.0.0.1:8023".parse().unwrap(),
///         tls: None,
///     }),
///     Address::Netrom {
///         alias: netrom::Alias::parse("WLNK").unwrap(),
///         quality: netrom::routing::Quality::new(200).unwrap(),
///     },
/// ];
/// assert_eq!(addrs.len(), 3);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// Reachable via a TCP socket.
    Tcp(TcpBinding),
    /// Reachable via an AX.25 callsign-SSID.
    Ax25 { id: station::Id, ports: Ports },
    /// Reachable via a NET/ROM alias, advertised at this quality.
    Netrom {
        /// NET/ROM node alias.
        alias: netrom::Alias,
        /// The quality to advertise the alias at.
        quality: netrom::routing::Quality,
    },
}

impl Address {
    fn tcp(&self) -> Option<&TcpBinding> {
        match self {
            Self::Tcp(binding) => Some(binding),
            Self::Ax25 { .. } | Self::Netrom { .. } => None,
        }
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tcp(binding) => write!(f, "{}", binding.addr),
            Self::Ax25 { id, .. } => write!(f, "{id}"),
            Self::Netrom { alias, quality } => write!(f, "{alias} (quality {quality})"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Ports {
    #[default]
    Every,
    Only(Vec<port::Name>),
}

/// The node's command interface: where it answers besides the station
/// callsign.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeService {
    address: Vec<Address>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the node's alias is netrom's: netrom {{ alias \"{0}\" }}")]
pub struct NodeAlias(pub netrom::Alias);

impl NodeService {
    pub fn new(address: Vec<Address>) -> Result<Self, NodeAlias> {
        match address.iter().find_map(|address| match address {
            Address::Netrom { alias, .. } => Some(*alias),
            _ => None,
        }) {
            Some(alias) => Err(NodeAlias(alias)),
            None => Ok(Self { address }),
        }
    }

    pub fn address(&self) -> &[Address] {
        &self.address
    }

    pub(crate) fn ax25_callsign(&self) -> Option<&station::Id> {
        self.address.iter().find_map(|address| match address {
            Address::Ax25 { id, .. } => Some(id),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeardConfig {
    pub keep: usize,
    pub every: std::time::Duration,
}

impl Default for HeardConfig {
    fn default() -> Self {
        Self { keep: 500, every: std::time::Duration::from_secs(300) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeaconConfig {
    pub name: String,
    pub from: Option<station::Id>,
    pub to: station::Id,
    pub via: Vec<station::Id>,
    pub ports: Vec<port::Name>,
    pub every: std::time::Duration,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Name(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a service name must not be empty")]
pub struct EmptyName;

impl Name {
    pub fn parse(text: &str) -> Result<Self, EmptyName> {
        if text.is_empty() { Err(EmptyName) } else { Ok(Self(text.to_owned())) }
    }

    /// A name the code itself gives a service.
    pub fn given(text: &'static str) -> Self {
        Self::parse(text).expect("a name the code gives is not empty")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program(PathBuf);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a program path must not be empty")]
pub struct EmptyProgram;

impl Program {
    pub fn parse(path: impl Into<PathBuf>) -> Result<Self, EmptyProgram> {
        let path = path.into();
        if path.as_os_str().is_empty() { Err(EmptyProgram) } else { Ok(Self(path)) }
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

/// External command service configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnServiceConfig {
    pub name: Name,
    pub program: Program,
    /// Arguments (not including argv\[0\]).
    pub args: Vec<OsString>,
    pub attach: Attach,
    /// Where this service is reachable.
    pub address: Vec<Address>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Attach {
    #[default]
    Tty,
    Socket,
    Pty {
        signals: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayServiceConfig {
    pub name: Name,
    pub call: GatewayCall,
    pub address: Vec<Address>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayCall {
    Ax25 { port: port::Name, dst: station::Id, via: Vec<station::Id> },
    Netrom { dst: station::Id },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbtpService {
    pub address: Vec<Address>,
}

/// All services offered by this station.
///
/// Presence means enabled: `None` = service not configured.
/// A station with no `services` block at all is valid (pure
/// digipeater/NET/ROM router).
///
/// ```
/// use urf::config::services::ServicesConfig;
///
/// let cfg = ServicesConfig::default();
/// assert!(cfg.telnet.is_none());
/// assert!(cfg.spawn.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServicesConfig {
    /// The node's command interface, where it names addresses of its own.
    pub node: Option<NodeService>,
    pub beacons: Vec<BeaconConfig>,
    pub heard: Option<HeardConfig>,
    /// The APRS digipeater and IGate.
    pub aprs: Option<super::AprsConfig>,
    /// Map the configured listeners through the router by UPnP.
    pub upnp: Option<super::UpnpConfig>,
    /// Telnet service.
    pub telnet: Option<TelnetConfig>,
    /// SSH service.
    pub ssh: Option<SshConfig>,
    /// HTTP service.
    pub http: Option<HttpConfig>,
    /// Finger service.
    pub finger: Option<FingerConfig>,
    /// Mail protocols (SMTP/POP3/NNTP).  Nesting follows ownership:
    /// disabling mail disables its internet protocols.
    pub bbs: Option<super::MailConfig>,
    /// Chat service.  Presence means enabled.
    pub chat: Option<ChatConfig>,
    /// The CONVERS conference.  Presence means enabled.
    pub convers: Option<super::ConversConfig>,
    pub relay: Option<super::RelayConfig>,
    /// External command services.
    pub spawn: Vec<SpawnServiceConfig>,
    pub gateway: Vec<GatewayServiceConfig>,
}

impl ServicesConfig {
    pub(crate) fn bindings(&self) -> impl Iterator<Item = &TcpBinding> {
        let mail = self.bbs.as_ref().map(|bbs| &bbs.listeners);
        self.listening()
            .into_iter()
            .chain(mail.map_or([None; 5], super::Listeners::listening))
            .flatten()
            .flatten()
            .chain(self.answering().filter_map(Address::tcp))
    }

    fn listening(&self) -> [Option<&[TcpBinding]>; 5] {
        [
            self.telnet.as_ref().map(|s| &*s.tcp),
            self.ssh.as_ref().map(|s| &*s.tcp),
            self.http.as_ref().map(|s| &*s.tcp),
            self.finger.as_ref().map(|s| &*s.tcp),
            self.relay.as_ref().map(|s| &*s.tcp),
        ]
    }

    fn answering(&self) -> impl Iterator<Item = &Address> {
        let bbs = self.bbs.as_ref();
        [
            self.node.as_ref().map(|s| &s.address),
            self.chat.as_ref().map(|s| &s.address),
            self.convers.as_ref().map(|s| &s.address),
            bbs.map(|s| &s.address),
            bbs.and_then(|s| s.abtp.as_ref()).map(|s| &s.address),
        ]
        .into_iter()
        .flatten()
        .chain(self.spawn.iter().map(|s| &s.address))
        .chain(self.gateway.iter().map(|s| &s.address))
        .flatten()
    }

    pub fn transmit_at(&self, listener: &SocketAddr) -> Transmit {
        let telnet = self.telnet.as_ref().filter(|t| t.tcp.iter().any(|b| b.addr == *listener));
        let ssh = self.ssh.as_ref().filter(|s| s.tcp.iter().any(|b| b.addr == *listener));
        match (telnet, ssh) {
            (Some(telnet), _) => telnet.transmit,
            (None, Some(ssh)) => ssh.transmit,
            (None, None) => Transmit::default(),
        }
    }

    /// Default services for a new station: telnet, SSH, and HTTP enabled.
    pub fn station_defaults() -> Self {
        Self {
            telnet: Some(TelnetConfig {
                tcp: Bindings::one(TcpBinding::any(8010)),
                transmit: Transmit::default(),
            }),
            ssh: Some(SshConfig {
                tcp: Bindings::one(TcpBinding::any(8022)),
                host_key: None,
                transmit: Transmit::default(),
            }),
            http: Some(HttpConfig { tcp: Bindings::one(TcpBinding::any(8080)), rhp_enabled: true }),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_binding_with_tls() {
        let binding = TcpBinding {
            addr: "[::1]:8443".parse().unwrap(),
            tls: Some(Tls::Own(TlsConfig {
                cert: "/etc/ubbnode/cert.pem".into(),
                key: "/etc/ubbnode/key.pem".into(),
            })),
        };
        assert_eq!(binding.addr.port(), 8443);
        assert!(binding.tls.is_some());
    }

    #[test]
    fn address_enum_variants() {
        let tcp = Address::Tcp(TcpBinding { addr: "127.0.0.1:8010".parse().unwrap(), tls: None });
        let ax25 = Address::Ax25 {
            id: station::Id::parse("N7LEM-3").unwrap(),
            ports: crate::config::services::Ports::Every,
        };
        let nr = Address::Netrom {
            alias: netrom::Alias::parse("WLNK").unwrap(),
            quality: netrom::routing::Quality::new(200).unwrap(),
        };

        assert!(matches!(tcp, Address::Tcp(_)));
        assert!(matches!(ax25, Address::Ax25 { .. }));
        assert!(matches!(nr, Address::Netrom { .. }));
    }

    #[test]
    fn services_config_default_is_empty() {
        let cfg = ServicesConfig::default();
        assert!(cfg.telnet.is_none());
        assert!(cfg.ssh.is_none());
        assert!(cfg.http.is_none());
        assert!(cfg.finger.is_none());
        assert!(cfg.bbs.is_none());
        assert!(cfg.chat.is_none());
        assert!(cfg.spawn.is_empty());
    }

    #[test]
    fn services_config_with_all_services() {
        let tcp = || TcpBinding { addr: "127.0.0.1:8010".parse().unwrap(), tls: None };
        let cfg = ServicesConfig {
            node: None,
            beacons: Vec::new(),
            heard: None,
            aprs: None,
            upnp: None,
            telnet: Some(TelnetConfig { tcp: Bindings::one(tcp()), transmit: Transmit::default() }),
            ssh: Some(SshConfig {
                tcp: Bindings::one(tcp()),
                host_key: None,
                transmit: Transmit::default(),
            }),
            http: Some(HttpConfig { tcp: Bindings::one(tcp()), rhp_enabled: true }),
            finger: Some(FingerConfig { tcp: Bindings::one(tcp()) }),
            bbs: Some(crate::config::MailConfig {
                listeners: crate::config::Listeners {
                    smtp: Some(crate::config::SmtpConfig { tcp: Bindings::one(tcp()) }),
                    ..Default::default()
                },
                ..Default::default()
            }),
            chat: Some(ChatConfig { address: Vec::new(), welcome: "Hello".into(), links: vec![] }),
            convers: Some(crate::config::ConversConfig::default()),
            relay: None,
            gateway: Vec::new(),
            spawn: vec![SpawnServiceConfig {
                name: Name::parse("TIP").unwrap(),
                program: Program::parse("/usr/local/bin/tip").unwrap(),
                args: Vec::new(),
                attach: Attach::Tty,
                address: Vec::new(),
            }],
        };
        assert!(cfg.telnet.is_some());
        assert!(cfg.ssh.is_some());
        assert!(cfg.http.as_ref().unwrap().rhp_enabled);
        assert_eq!(cfg.bbs.as_ref().unwrap().listeners.smtp.as_ref().unwrap().tcp.len(), 1);
        assert!(cfg.chat.is_some());
        assert_eq!(cfg.spawn.len(), 1);
    }

    #[test]
    fn http_dual_binding() {
        let cfg = HttpConfig {
            tcp: Bindings::new(vec![
                TcpBinding { addr: "0.0.0.0:8080".parse().unwrap(), tls: None },
                TcpBinding {
                    addr: "0.0.0.0:8443".parse().unwrap(),
                    tls: Some(Tls::Own(TlsConfig {
                        cert: "/etc/ubbnode/cert.pem".into(),
                        key: "/etc/ubbnode/key.pem".into(),
                    })),
                },
            ])
            .unwrap(),
            rhp_enabled: true,
        };
        assert_eq!(cfg.tcp.len(), 2);
        assert!(cfg.tcp[0].tls.is_none());
        assert!(cfg.tcp[1].tls.is_some());
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_name_and_a_program_parse_back(name in ".+", program in ".+") {
                let parsed = Name::parse(&name).unwrap();
                prop_assert_eq!(Name::parse(&parsed.to_string()), Ok(parsed));
                let parsed = Program::parse(program.as_str()).unwrap();
                prop_assert_eq!(Program::parse(parsed.as_path()), Ok(parsed));
            }

            #[test]
            fn any_text_is_a_name_and_a_program_or_is_refused(text in any::<String>()) {
                prop_assert_eq!(Name::parse(&text).is_ok(), !text.is_empty());
                prop_assert_eq!(Program::parse(text.as_str()).is_ok(), !text.is_empty());
            }
        }
    }

    #[test]
    fn a_service_name_is_a_word() {
        assert_eq!(Name::parse("WLNK").map(|n| n.to_string()), Ok("WLNK".to_owned()));
        assert_eq!(Name::parse(""), Err(EmptyName));
        assert_eq!(EmptyName.to_string(), "a service name must not be empty");
    }

    #[test]
    fn a_program_is_a_path() {
        assert_eq!(
            Program::parse("/usr/local/bin/pat").map(|p| p.as_path().to_owned()),
            Ok(PathBuf::from("/usr/local/bin/pat"))
        );
        assert_eq!(Program::parse(""), Err(EmptyProgram));
        assert_eq!(EmptyProgram.to_string(), "a program path must not be empty");
    }

    #[test]
    fn a_listener_is_found_by_the_address_a_caller_reached_it_on() {
        let bind = |addr: &str| TcpBinding { addr: addr.parse().unwrap(), tls: None };
        let at = |addr: &str| -> SocketAddr { addr.parse().unwrap() };
        let services = ServicesConfig {
            telnet: Some(TelnetConfig {
                tcp: Bindings::new(vec![bind("127.0.0.1:8010"), bind("192.0.2.1:8010")]).unwrap(),
                transmit: Transmit::Anyone,
            }),
            ssh: Some(SshConfig {
                tcp: Bindings::one(bind("127.0.0.1:8022")),
                host_key: None,
                transmit: Transmit::Proved,
            }),
            ..ServicesConfig::default()
        };
        assert_eq!(services.transmit_at(&at("127.0.0.1:8010")), Transmit::Anyone);
        assert_eq!(services.transmit_at(&at("192.0.2.1:8010")), Transmit::Anyone);
        assert_eq!(services.transmit_at(&at("127.0.0.1:8022")), Transmit::Proved);
        assert_eq!(
            services.transmit_at(&at("127.0.0.1:9999")),
            Transmit::Local,
            "an address no listener was configured at is nothing this station serves"
        );
    }

    #[test]
    fn who_may_transmit_having_proved_nothing() {
        let at = |addr: &str| -> SocketAddr { addr.parse().unwrap() };
        assert!(Transmit::Anyone.allows(&at("192.0.2.1:8010")));
        assert!(Transmit::Anyone.allows(&at("127.0.0.1:8010")));
        assert!(Transmit::Local.allows(&at("127.0.0.1:8010")));
        assert!(Transmit::Local.allows(&at("[::1]:8010")));
        assert!(!Transmit::Local.allows(&at("192.0.2.1:8010")));
        assert!(!Transmit::Proved.allows(&at("127.0.0.1:8010")));
        assert!(!Transmit::Proved.allows(&at("192.0.2.1:8010")));
    }

    #[test]
    fn bindings_are_at_least_one() {
        assert_eq!(Bindings::try_from(Vec::new()), Err(NoBindings));
        let binding = TcpBinding { addr: "[::1]:8443".parse().unwrap(), tls: None };
        let bindings = Bindings::try_from(vec![binding.clone()]).unwrap();
        assert_eq!(bindings[..], std::slice::from_ref(&binding)[..]);
        assert_eq!(Address::Tcp(binding).to_string(), "[::1]:8443");
    }
}
