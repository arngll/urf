// SPDX-License-Identifier: MIT

//! Service types for the unified service hierarchy.
//!
//! Design: [services-config](/docs/design/services-config.md)
//!
//! Every service declares where it is reachable.  Internet services
//! (telnet, ssh, http, etc.) hold [`TcpBinding`] entries directly.
//! Radio-reachable services (spawn, agw) hold [`Address`] entries
//! which can be TCP, AX.25, or NET/ROM.

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;

use derive_builder::Builder;
use serde::{Deserialize, Serialize};

use crate::types::config::ConfigBuildError;
use crate::types::netrom;
use crate::types::station;

// Re-export parent module types used in ServicesConfig.
use super::{ChatConfig, FingerConfig, HttpConfig, SshConfig, TelnetConfig, Transmit};

/// A resolved TCP binding, optionally with TLS.
///
/// Host and port from the KDL config are resolved at parse time via
/// `getaddrinfo`; this struct holds the resolved [`SocketAddr`].
///
/// ```
/// use std::net::SocketAddr;
/// use usrv::types::config::services::TcpBinding;
///
/// let binding = TcpBinding {
///     addr: "127.0.0.1:8010".parse().unwrap(),
///     tls: None,
/// };
/// assert_eq!(binding.addr.port(), 8010);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TcpBinding {
    /// Resolved socket address.
    pub addr: SocketAddr,
    /// Per-binding TLS configuration, if any.
    pub tls: Option<TlsConfig>,
}

impl TcpBinding {
    /// Create a plaintext binding on all interfaces for the given port.
    pub fn any(port: u16) -> Self {
        Self { addr: SocketAddr::from(([0, 0, 0, 0], port)), tls: None }
    }
}

/// The TCP bindings of a service: one at least, since a service with
/// nothing to listen on is not a service.  Parsed, not checked: the
/// parser and serde refuse an empty list, so the first binding is
/// always there to be taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<TcpBinding>", into = "Vec<TcpBinding>")]
pub struct Bindings(Vec<TcpBinding>);

impl Bindings {
    /// These bindings, when there is at least one.
    pub fn new(bindings: Vec<TcpBinding>) -> Option<Self> {
        (!bindings.is_empty()).then_some(Self(bindings))
    }

    /// One binding.
    pub fn one(binding: TcpBinding) -> Self {
        Self(vec![binding])
    }

    /// The first binding, which every service has.
    pub fn first(&self) -> &TcpBinding {
        &self.0[0]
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

impl From<Bindings> for Vec<TcpBinding> {
    fn from(bindings: Bindings) -> Self {
        bindings.0
    }
}

/// A service with nothing to listen on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoBindings;

impl std::fmt::Display for NoBindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a service needs at least one tcp binding")
    }
}

impl std::error::Error for NoBindings {}

/// Per-binding TLS configuration.
///
/// Each TCP binding can have its own certificate and key, replacing
/// the global `TlsConfig`.
///
/// ```
/// use usrv::types::config::services::TlsConfig;
///
/// let tls = TlsConfig {
///     cert: "/etc/noded/cert.pem".into(),
///     key: "/etc/noded/key.pem".into(),
/// };
/// assert!(tls.cert.ends_with("cert.pem"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsConfig {
    /// Path to PEM-encoded certificate chain.
    pub cert: PathBuf,
    /// Path to PEM-encoded private key.
    pub key: PathBuf,
}

/// A multi-transport address binding.
///
/// Used by services reachable via AX.25, NET/ROM, and/or TCP
/// (e.g., spawn services and the AGW emulator).
///
/// ```
/// use usrv::types::config::services::{Address, Ports, TcpBinding};
/// use usrv::types::{netrom, station};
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ports {
    #[default]
    Every,
    Only(Vec<String>),
}

/// The node's command interface: where it answers besides the station
/// callsign, and the NET/ROM aliases it is advertised under.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeService {
    pub address: Vec<Address>,
}

impl NodeService {
    pub fn ax25_callsign(&self) -> Option<&station::Id> {
        self.address.iter().find_map(|address| match address {
            Address::Ax25 { id, .. } => Some(id),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeardConfig {
    pub keep: usize,
    pub every: std::time::Duration,
}

impl Default for HeardConfig {
    fn default() -> Self {
        Self { keep: 500, every: std::time::Duration::from_secs(300) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeaconConfig {
    pub name: String,
    pub from: Option<station::Id>,
    pub to: station::Id,
    pub via: Vec<station::Id>,
    pub ports: Vec<String>,
    pub every: std::time::Duration,
    pub text: String,
}

/// External command service configuration.
///
/// Constructed via [`SpawnServiceConfigBuilder`]; the builder validates
/// that `name` and `program` are non-empty.
///
/// ```
/// use usrv::types::config::services::SpawnServiceConfigBuilder;
///
/// let cfg = SpawnServiceConfigBuilder::default()
///     .name("TIP")
///     .program("/usr/local/bin/tip")
///     .args(vec!["--raw".into()])
///     .build()
///     .unwrap();
/// assert_eq!(cfg.name, "TIP");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError", validate = "Self::validate"), setter(into))]
pub struct SpawnServiceConfig {
    /// Command name (typed at node prompt, shown in APPLICATIONS).
    pub name: String,
    /// Program path.
    pub program: PathBuf,
    /// Arguments (not including argv\[0\]).
    #[builder(default)]
    pub args: Vec<OsString>,
    /// Where this service is reachable.
    #[builder(default)]
    pub address: Vec<Address>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayServiceConfig {
    pub name: String,
    pub call: GatewayCall,
    pub address: Vec<Address>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GatewayCall {
    Ax25 { port: String, dst: station::Id, via: Vec<station::Id> },
    Netrom { dst: station::Id },
}

impl SpawnServiceConfigBuilder {
    fn validate(&self) -> Result<(), String> {
        if self.name.as_deref().is_none_or(|n| n.is_empty()) {
            return Err("spawn service name must not be empty".into());
        }
        if self.program.as_ref().is_none_or(|p| p.as_os_str().is_empty()) {
            return Err("spawn service program path must not be empty".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
/// use usrv::types::config::services::ServicesConfig;
///
/// let cfg = ServicesConfig::default();
/// assert!(cfg.telnet.is_none());
/// assert!(cfg.spawn.is_empty());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ServicesConfig {
    /// The node's command interface, where it names addresses of its own.
    #[serde(default)]
    pub node: Option<NodeService>,
    #[serde(default)]
    pub beacons: Vec<BeaconConfig>,
    #[serde(default)]
    pub heard: Option<HeardConfig>,
    /// The APRS digipeater and IGate.
    #[serde(default)]
    pub aprs: Option<super::AprsStationConfig>,
    /// Map the configured listeners through the router by UPnP.
    #[serde(default)]
    pub upnp: Option<super::UpnpConfig>,
    /// The MQTT bridge, publishing what the station hears to a broker.
    #[serde(default)]
    pub mqtt: Option<super::MqttConfig>,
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
            tls: Some(TlsConfig {
                cert: "/etc/noded/cert.pem".into(),
                key: "/etc/noded/key.pem".into(),
            }),
        };
        assert_eq!(binding.addr.port(), 8443);
        assert!(binding.tls.is_some());
    }

    #[test]
    fn address_enum_variants() {
        let tcp = Address::Tcp(TcpBinding { addr: "127.0.0.1:8010".parse().unwrap(), tls: None });
        let ax25 = Address::Ax25 {
            id: station::Id::parse("N7LEM-3").unwrap(),
            ports: crate::types::config::services::Ports::Every,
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
            mqtt: None,
            telnet: Some(TelnetConfig { tcp: Bindings::one(tcp()), transmit: Transmit::default() }),
            ssh: Some(SshConfig {
                tcp: Bindings::one(tcp()),
                host_key: None,
                transmit: Transmit::default(),
            }),
            http: Some(HttpConfig { tcp: Bindings::one(tcp()), rhp_enabled: true }),
            finger: Some(FingerConfig { tcp: Bindings::one(tcp()) }),
            bbs: Some(crate::types::config::MailConfig {
                smtp: Some(crate::types::config::SmtpConfig { tcp: Bindings::one(tcp()) }),
                ..Default::default()
            }),
            chat: Some(ChatConfig { address: Vec::new(), welcome: "Hello".into(), links: vec![] }),
            convers: Some(crate::types::config::ConversConfig::default()),
            relay: None,
            gateway: Vec::new(),
            spawn: vec![
                SpawnServiceConfigBuilder::default()
                    .name("TIP")
                    .program("/usr/local/bin/tip")
                    .build()
                    .unwrap(),
            ],
        };
        assert!(cfg.telnet.is_some());
        assert!(cfg.ssh.is_some());
        assert!(cfg.http.as_ref().unwrap().rhp_enabled);
        assert_eq!(cfg.bbs.as_ref().unwrap().smtp.as_ref().unwrap().tcp.len(), 1);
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
                    tls: Some(TlsConfig {
                        cert: "/etc/noded/cert.pem".into(),
                        key: "/etc/noded/key.pem".into(),
                    }),
                },
            ])
            .unwrap(),
            rhp_enabled: true,
        };
        assert_eq!(cfg.tcp.len(), 2);
        assert!(cfg.tcp[0].tls.is_none());
        assert!(cfg.tcp[1].tls.is_some());
    }

    #[test]
    fn spawn_service_config_roundtrip() {
        let cfg = SpawnServiceConfigBuilder::default()
            .name("WLNK")
            .program("/usr/local/bin/pat")
            .args(vec!["http".into()])
            .address(vec![
                Address::Ax25 {
                    id: station::Id::parse("N7LEM-10").unwrap(),
                    ports: crate::types::config::services::Ports::Every,
                },
                Address::Netrom {
                    alias: netrom::Alias::parse("WLNK").unwrap(),
                    quality: netrom::routing::Quality::new(200).unwrap(),
                },
            ])
            .build()
            .unwrap();
        assert_eq!(cfg.name, "WLNK");
        assert_eq!(cfg.args.len(), 1);
        assert_eq!(cfg.address.len(), 2);
    }

    #[test]
    fn spawn_service_rejects_empty_program() {
        let result = SpawnServiceConfigBuilder::default().name("BAD").program("").build();
        assert!(result.is_err(), "empty program path must be rejected");
    }

    #[test]
    fn spawn_service_rejects_empty_name() {
        let result =
            SpawnServiceConfigBuilder::default().program("/usr/local/bin/tip").name("").build();
        assert!(result.is_err(), "empty name must be rejected");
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
}
