// SPDX-License-Identifier: ISC

use super::*;
use crate::types::config::{
    self, IspConfig, MailConfig, StationConfig, StorageConfig, TelemetryConfig,
};

// ── Station configuration ────────────────────────────────────────

/// Hierarchical station configuration.
///
/// The canonical configuration type for the ubbnode node, parsed from KDL
/// by `crate::config`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The station: its callsigns, texts and locator.
    pub station: StationConfig,
    pub netrom: Option<config::NetromStation>,
    pub tls: Option<config::Tls>,
    /// Where the protocol engine is (`None` = unattached).
    pub tnc: Option<config::TncConfig>,
    pub sessions: Option<config::SessionsConfig>,
    pub daemon: Option<config::DaemonConfig>,
    /// All services offered by this station.
    ///
    /// `None` means the configuration named no services; the binary
    /// decides what that means (ubbnode applies
    /// [`ServicesConfig::station_defaults`](crate::types::config::services::ServicesConfig::station_defaults); the sessiond
    /// daemon rejects configured services).
    pub services: Option<config::services::ServicesConfig>,
    /// OpenTelemetry and logging.
    pub telemetry: TelemetryConfig,
    /// Storage paths.
    pub storage: StorageConfig,
    /// ISP gateway configuration.
    pub isp: Option<IspConfig>,
}

impl Config {
    #[cfg(any(test, feature = "test-util"))]
    pub fn new(station: StationConfig) -> Self {
        Self {
            station,
            netrom: None,
            tls: None,
            tnc: None,
            sessions: None,
            daemon: None,
            services: None,
            telemetry: TelemetryConfig::default(),
            storage: StorageConfig::default(),
            isp: None,
        }
    }

    /// The BBS, when the station runs one.
    pub fn mail(&self) -> Option<&MailConfig> {
        self.services.as_ref()?.bbs.as_ref()
    }

    /// The APRS service, when the station runs one.
    pub fn aprs(&self) -> Option<&config::AprsConfig> {
        self.services.as_ref()?.aprs.as_ref()
    }

    /// The node's NET/ROM alias: the first alias its node service is
    /// advertised under, when it has one.
    pub fn node_alias(&self) -> Option<&crate::types::netrom::Alias> {
        self.services.as_ref()?.node.as_ref()?.address.iter().find_map(|a| match a {
            config::services::Address::Netrom { alias, .. } => Some(alias),
            _ => None,
        })
    }

    /// The callsign the node answers on over AX.25, which is what a call
    /// it places for a caller goes out as.
    pub fn node_ax25_callsign(&self) -> Option<&Id> {
        self.services.as_ref()?.node.as_ref()?.ax25_callsign()
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn storage_is_in_memory_only_when_it_says_so() {
        let mut storage = config::StorageConfig::default();
        assert!(!storage.in_memory());
        storage.sqlite_data_dir = ":memory:".into();
        assert!(storage.in_memory());
    }

    #[test]
    fn a_new_station_config_has_sensible_values() {
        let sc = Config::new(StationConfig::new(Id::parse("N7LEM").unwrap()));
        assert_eq!(sc.station.id.to_string(), "N7LEM");
        // A config that names no services stays honest: the binary
        // decides what "no services" means (ubbnode applies the
        // station defaults; the daemon requires the absence).
        assert!(sc.services.is_none());
        assert!(sc.telemetry.otlp_endpoint.is_none());
        assert_eq!(sc.storage.sqlite_data_dir, std::path::Path::new("./data"));
        assert!(sc.aprs().is_none());
        assert!(sc.mail().is_none());
    }

    #[test]
    fn the_node_answers_over_ax25_on_the_first_callsign_its_service_names() {
        use config::services::{Address, NodeService, Ports, ServicesConfig};
        let id = |text: &str| Id::parse(text).unwrap();
        let mut sc = Config::new(StationConfig::new(id("N7LEM")));
        assert_eq!(sc.node_ax25_callsign(), None);
        sc.services = Some(ServicesConfig {
            node: Some(NodeService {
                address: vec![
                    Address::Netrom {
                        alias: crate::types::netrom::Alias::parse("LEMHUB").unwrap(),
                        quality: crate::types::netrom::routing::Quality::new(200).unwrap(),
                    },
                    Address::Ax25 { id: id("N7LEM-3"), ports: Ports::Every },
                    Address::Ax25 { id: id("N7LEM-4"), ports: Ports::Every },
                ],
            }),
            ..ServicesConfig::default()
        });
        assert_eq!(sc.node_ax25_callsign(), Some(&id("N7LEM-3")));
    }
}
