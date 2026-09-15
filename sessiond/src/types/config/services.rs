// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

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
use super::{
    ChatConfig, FingerConfig, FtpConfig, HttpConfig, ImapConfig, NntpConfig, Pop3Config,
    SmtpConfig, SshConfig, TelnetConfig,
};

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

/// Per-binding TLS configuration.
///
/// Each TCP binding can have its own certificate and key, replacing
/// the global `TlsConfig`.
///
/// ```
/// use usrv::types::config::services::TlsConfig;
///
/// let tls = TlsConfig {
///     cert: "/etc/ubpq/cert.pem".into(),
///     key: "/etc/ubpq/key.pem".into(),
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
/// use usrv::types::config::services::{Address, TcpBinding};
/// use usrv::types::{netrom, station};
///
/// let addrs = vec![
///     Address::Ax25(station::Id::parse("N7LEM-3").unwrap()),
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
    Ax25(station::Id),
    /// Reachable via a NET/ROM alias, advertised at this quality.
    Netrom {
        /// NET/ROM node alias.
        alias: netrom::Alias,
        /// The quality to advertise the alias at.
        quality: netrom::routing::Quality,
    },
}

/// The node's command interface: where it answers besides the station
/// callsign, and the NET/ROM aliases it is advertised under.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeService {
    pub address: Vec<Address>,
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

/// Mail internet protocols wrapper.
///
/// Nesting follows ownership: SMTP, POP3, and NNTP are children of
/// mail.  Disabling mail disables its internet protocols.
///
/// ```
/// use usrv::types::config::services::{MailProtocols, TcpBinding};
/// use usrv::types::config::SmtpConfig;
///
/// let cfg = MailProtocols {
///     address: Vec::new(),
///     smtp: Some(SmtpConfig {
///         tcp: vec![TcpBinding {
///             addr: "127.0.0.1:25".parse().unwrap(),
///             tls: None,
///         }],
///     }),
///     pop3: None,
///     nntp: None,
///     imap: None,
///     ftp: None,
///     abtp: None,
/// };
/// assert!(cfg.smtp.is_some());
/// assert!(cfg.pop3.is_none());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailProtocols {
    /// Where the BBS answers callers: its own AX.25 callsign, its
    /// NET/ROM alias, or both.  Empty means the BBS is reachable
    /// only by command from the node.
    #[serde(default)]
    pub address: Vec<Address>,
    /// SMTP server, if enabled.
    pub smtp: Option<SmtpConfig>,
    /// POP3 server, if enabled.
    pub pop3: Option<Pop3Config>,
    /// NNTP server, if enabled.
    pub nntp: Option<NntpConfig>,
    /// IMAP4 server, if enabled.
    #[serde(default)]
    pub imap: Option<ImapConfig>,
    /// FTP server (read-only access to message store), if enabled.
    #[serde(default)]
    pub ftp: Option<FtpConfig>,
    #[serde(default)]
    pub abtp: Option<AbtpService>,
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
    /// The APRS digipeater and IGate.
    #[serde(default)]
    pub aprs: Option<super::AprsStationConfig>,
    /// Map the configured listeners through the router by UPnP.
    #[serde(default)]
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
    pub mail: Option<MailProtocols>,
    /// Chat service.  Presence means enabled.
    pub chat: Option<ChatConfig>,
    pub relay: Option<super::RelayConfig>,
    /// External command services.
    pub spawn: Vec<SpawnServiceConfig>,
}

impl ServicesConfig {
    /// Default services for a new station: telnet, SSH, and HTTP enabled.
    pub fn station_defaults() -> Self {
        Self {
            telnet: Some(TelnetConfig { tcp: vec![TcpBinding::any(8010)] }),
            ssh: Some(SshConfig { tcp: vec![TcpBinding::any(8022)], host_key: None }),
            http: Some(HttpConfig { tcp: vec![TcpBinding::any(8080)], rhp_enabled: true }),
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
                cert: "/etc/ubpq/cert.pem".into(),
                key: "/etc/ubpq/key.pem".into(),
            }),
        };
        assert_eq!(binding.addr.port(), 8443);
        assert!(binding.tls.is_some());
    }

    #[test]
    fn address_enum_variants() {
        let tcp = Address::Tcp(TcpBinding { addr: "127.0.0.1:8010".parse().unwrap(), tls: None });
        let ax25 = Address::Ax25(station::Id::parse("N7LEM-3").unwrap());
        let nr = Address::Netrom {
            alias: netrom::Alias::parse("WLNK").unwrap(),
            quality: netrom::routing::Quality::new(200).unwrap(),
        };

        assert!(matches!(tcp, Address::Tcp(_)));
        assert!(matches!(ax25, Address::Ax25(_)));
        assert!(matches!(nr, Address::Netrom { .. }));
    }

    #[test]
    fn services_config_default_is_empty() {
        let cfg = ServicesConfig::default();
        assert!(cfg.telnet.is_none());
        assert!(cfg.ssh.is_none());
        assert!(cfg.http.is_none());
        assert!(cfg.finger.is_none());
        assert!(cfg.mail.is_none());
        assert!(cfg.chat.is_none());
        assert!(cfg.spawn.is_empty());
    }

    #[test]
    fn services_config_with_all_services() {
        let tcp = || TcpBinding { addr: "127.0.0.1:8010".parse().unwrap(), tls: None };
        let cfg = ServicesConfig {
            node: None,
            aprs: None,
            upnp: None,
            telnet: Some(TelnetConfig { tcp: vec![tcp()] }),
            ssh: Some(SshConfig { tcp: vec![tcp()], host_key: None }),
            http: Some(HttpConfig { tcp: vec![tcp()], rhp_enabled: true }),
            finger: Some(FingerConfig { tcp: vec![tcp()] }),
            mail: Some(MailProtocols {
                address: Vec::new(),
                smtp: Some(SmtpConfig { tcp: vec![tcp()] }),
                pop3: None,
                nntp: None,
                imap: None,
                ftp: None,
                abtp: None,
            }),
            chat: Some(ChatConfig { address: Vec::new(), welcome: "Hello".into(), links: vec![] }),
            relay: None,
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
        assert_eq!(cfg.mail.as_ref().unwrap().smtp.as_ref().unwrap().tcp.len(), 1);
        assert!(cfg.chat.is_some());
        assert_eq!(cfg.spawn.len(), 1);
    }

    #[test]
    fn mail_protocols_nesting() {
        let cfg = MailProtocols {
            address: Vec::new(),
            smtp: Some(SmtpConfig {
                tcp: vec![TcpBinding { addr: "127.0.0.1:25".parse().unwrap(), tls: None }],
            }),
            pop3: Some(Pop3Config {
                tcp: vec![TcpBinding { addr: "127.0.0.1:110".parse().unwrap(), tls: None }],
            }),
            nntp: Some(NntpConfig {
                tcp: vec![TcpBinding { addr: "127.0.0.1:119".parse().unwrap(), tls: None }],
            }),
            imap: None,
            ftp: None,
            abtp: None,
        };
        assert_eq!(cfg.smtp.as_ref().unwrap().tcp[0].addr.port(), 25);
        assert_eq!(cfg.pop3.as_ref().unwrap().tcp[0].addr.port(), 110);
        assert_eq!(cfg.nntp.as_ref().unwrap().tcp[0].addr.port(), 119);
    }

    #[test]
    fn http_dual_binding() {
        let cfg = HttpConfig {
            tcp: vec![
                TcpBinding { addr: "0.0.0.0:8080".parse().unwrap(), tls: None },
                TcpBinding {
                    addr: "0.0.0.0:8443".parse().unwrap(),
                    tls: Some(TlsConfig {
                        cert: "/etc/ubpq/cert.pem".into(),
                        key: "/etc/ubpq/key.pem".into(),
                    }),
                },
            ],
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
                Address::Ax25(station::Id::parse("N7LEM-10").unwrap()),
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
}
