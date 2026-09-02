// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! UPnP port mapping via IGD (Internet Gateway Device) protocol.
//!
//! Discovers the local gateway and adds/removes port mappings for the
//! node's TCP services (HTTP, telnet, AGW, etc.) at startup/shutdown.
//! Uses the `igd-next` crate for real SSDP discovery and SOAP calls.

use std::net::{SocketAddr, SocketAddrV4};
use std::time::Duration;

use igd_next::aio::Gateway;
use igd_next::aio::tokio as igd_aio;
use igd_next::{PortMappingProtocol, SearchOptions};

/// Default lease duration in seconds (1 hour). An infinite lease (0) would
/// be rejected by many consumer gateways, so 3600 is safer.  Callers
/// must re-add mappings via [`upnp_renew`] before this elapses.
pub const DEFAULT_LEASE_SECS: u32 = 3600;

/// Discovery timeout for SSDP search.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// A UPnP port mapping request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMapping {
    /// Internal port (our service port).
    pub internal_port: u16,
    /// External port (exposed on gateway).
    pub external_port: u16,
    /// Protocol ("TCP" or "UDP").
    pub protocol: String,
    /// Description for the mapping.
    pub description: String,
}

impl PortMapping {
    /// Convert the protocol string to the `igd-next` enum.
    pub fn mapping_protocol(&self) -> PortMappingProtocol {
        if self.protocol.eq_ignore_ascii_case("UDP") {
            PortMappingProtocol::UDP
        } else {
            PortMappingProtocol::TCP
        }
    }
}

/// Result of UPnP operations.
#[derive(Debug)]
pub struct UpnpResult {
    /// Successfully mapped ports.
    pub mapped: Vec<PortMapping>,
    /// Failed mappings with error messages.
    pub failed: Vec<(PortMapping, String)>,
    /// External IP address discovered (if any).
    pub external_ip: Option<String>,
}

/// Initialize UPnP port mappings.
///
/// Attempts to discover the local IGD gateway and add the requested
/// port mappings. Returns results for each mapping attempt.
///
/// This is a best-effort operation -- failures are logged but not fatal.
pub async fn upnp_init(mappings: &[PortMapping], local_ip: SocketAddrV4) -> UpnpResult {
    let mut result = UpnpResult { mapped: Vec::new(), failed: Vec::new(), external_ip: None };

    if mappings.is_empty() {
        return result;
    }

    log::info!("UPnP: searching for IGD gateway...");

    let options = SearchOptions { timeout: Some(DISCOVERY_TIMEOUT), ..Default::default() };

    let gateway: Gateway<igd_aio::Tokio> = match igd_aio::search_gateway(options).await {
        Ok(gw) => {
            log::info!("UPnP: found gateway at {}", gw.addr);
            gw
        }
        Err(e) => {
            log::warn!("UPnP: gateway discovery failed: {e}");
            for mapping in mappings {
                result.failed.push((mapping.clone(), format!("gateway discovery failed: {e}")));
            }
            return result;
        }
    };

    // Try to get external IP
    match gateway.get_external_ip().await {
        Ok(ip) => {
            log::info!("UPnP: external IP is {ip}");
            result.external_ip = Some(ip.to_string());
        }
        Err(e) => {
            log::warn!("UPnP: could not get external IP: {e}");
        }
    }

    // Add port mappings
    for mapping in mappings {
        let protocol = mapping.mapping_protocol();
        let local_addr = SocketAddr::V4(SocketAddrV4::new(*local_ip.ip(), mapping.internal_port));

        log::info!(
            "UPnP: mapping {} {} ext:{} -> {}",
            mapping.protocol,
            mapping.description,
            mapping.external_port,
            local_addr,
        );

        match gateway
            .add_port(
                protocol,
                mapping.external_port,
                local_addr,
                DEFAULT_LEASE_SECS,
                &mapping.description,
            )
            .await
        {
            Ok(()) => {
                log::info!(
                    "UPnP: successfully mapped {} ext:{}",
                    mapping.description,
                    mapping.external_port
                );
                result.mapped.push(mapping.clone());
            }
            Err(e) => {
                log::warn!(
                    "UPnP: failed to map {} ext:{}: {}",
                    mapping.description,
                    mapping.external_port,
                    e
                );
                result.failed.push((mapping.clone(), e.to_string()));
            }
        }
    }

    result
}

/// Remove UPnP port mappings (cleanup on shutdown).
///
/// Best-effort: logs errors but does not propagate them.
pub async fn upnp_cleanup(mappings: &[PortMapping]) {
    if mappings.is_empty() {
        return;
    }

    let options = SearchOptions { timeout: Some(DISCOVERY_TIMEOUT), ..Default::default() };

    let gateway: Gateway<igd_aio::Tokio> = match igd_aio::search_gateway(options).await {
        Ok(gw) => gw,
        Err(e) => {
            log::warn!("UPnP cleanup: gateway discovery failed: {e}");
            return;
        }
    };

    for mapping in mappings {
        let protocol = mapping.mapping_protocol();
        log::info!(
            "UPnP: removing {} {} ext:{}",
            mapping.protocol,
            mapping.description,
            mapping.external_port,
        );
        if let Err(e) = gateway.remove_port(protocol, mapping.external_port).await {
            log::warn!(
                "UPnP: failed to remove {} ext:{}: {}",
                mapping.description,
                mapping.external_port,
                e
            );
        }
    }
}

/// Renew UPnP port mappings (call periodically, e.g. every 30 minutes).
///
/// Simply re-adds the mappings with a fresh lease duration.
pub async fn upnp_renew(mappings: &[PortMapping], local_ip: SocketAddrV4) {
    if mappings.is_empty() {
        return;
    }

    let options = SearchOptions { timeout: Some(DISCOVERY_TIMEOUT), ..Default::default() };

    let gateway: Gateway<igd_aio::Tokio> = match igd_aio::search_gateway(options).await {
        Ok(gw) => gw,
        Err(e) => {
            log::warn!("UPnP renew: gateway discovery failed: {e}");
            return;
        }
    };

    for mapping in mappings {
        let protocol = mapping.mapping_protocol();
        let local_addr = SocketAddr::V4(SocketAddrV4::new(*local_ip.ip(), mapping.internal_port));

        if let Err(e) = gateway
            .add_port(
                protocol,
                mapping.external_port,
                local_addr,
                DEFAULT_LEASE_SECS,
                &mapping.description,
            )
            .await
        {
            log::warn!(
                "UPnP renew: failed to renew {} ext:{}: {}",
                mapping.description,
                mapping.external_port,
                e
            );
        }
    }
}

/// Build the default set of port mappings from node configuration.
pub fn build_mappings(
    http_port: u16,
    telnet_port: u16,
    agw_port: u16,
    node_id: &str,
) -> Vec<PortMapping> {
    let mut mappings = Vec::new();

    if http_port > 0 {
        mappings.push(PortMapping {
            internal_port: http_port,
            external_port: http_port,
            protocol: "TCP".into(),
            description: format!("{node_id} HTTP"),
        });
    }

    if telnet_port > 0 {
        mappings.push(PortMapping {
            internal_port: telnet_port,
            external_port: telnet_port,
            protocol: "TCP".into(),
            description: format!("{node_id} Telnet"),
        });
    }

    if agw_port > 0 {
        mappings.push(PortMapping {
            internal_port: agw_port,
            external_port: agw_port,
            protocol: "TCP".into(),
            description: format!("{node_id} AGW"),
        });
    }

    mappings
}

/// Build a mapping for a single additional service port.
pub fn mapping_for(port: u16, protocol: &str, description: &str) -> PortMapping {
    PortMapping {
        internal_port: port,
        external_port: port,
        protocol: protocol.into(),
        description: description.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_mapping_protocol_tcp() {
        let m = PortMapping {
            internal_port: 8080,
            external_port: 8080,
            protocol: "TCP".into(),
            description: "test".into(),
        };
        assert!(matches!(m.mapping_protocol(), PortMappingProtocol::TCP));
    }

    #[test]
    fn port_mapping_protocol_udp() {
        let m = PortMapping {
            internal_port: 10093,
            external_port: 10093,
            protocol: "UDP".into(),
            description: "test".into(),
        };
        assert!(matches!(m.mapping_protocol(), PortMappingProtocol::UDP));
    }

    #[test]
    fn port_mapping_protocol_case_insensitive() {
        let m = PortMapping {
            internal_port: 80,
            external_port: 80,
            protocol: "tcp".into(),
            description: "test".into(),
        };
        assert!(matches!(m.mapping_protocol(), PortMappingProtocol::TCP));

        let m2 = PortMapping {
            internal_port: 80,
            external_port: 80,
            protocol: "Udp".into(),
            description: "test".into(),
        };
        assert!(matches!(m2.mapping_protocol(), PortMappingProtocol::UDP));
    }

    #[test]
    fn build_mappings_all_ports() {
        let mappings = build_mappings(8080, 8010, 8001, "N7LEM");
        assert_eq!(mappings.len(), 3);
        assert_eq!(mappings[0].internal_port, 8080);
        assert_eq!(mappings[0].description, "N7LEM HTTP");
        assert_eq!(mappings[1].internal_port, 8010);
        assert_eq!(mappings[1].description, "N7LEM Telnet");
        assert_eq!(mappings[2].internal_port, 8001);
        assert_eq!(mappings[2].description, "N7LEM AGW");
    }

    #[test]
    fn build_mappings_skip_zero() {
        let mappings = build_mappings(8080, 0, 0, "N7LEM");
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].description, "N7LEM HTTP");
    }

    #[test]
    fn build_mappings_empty() {
        let mappings = build_mappings(0, 0, 0, "N7LEM");
        assert!(mappings.is_empty());
    }

    #[test]
    fn mapping_for_helper() {
        let m = mapping_for(8080, "TCP", "N7LEM HTTP");
        assert_eq!(m.internal_port, 8080);
        assert_eq!(m.external_port, 8080);
        assert_eq!(m.protocol, "TCP");
        assert_eq!(m.description, "N7LEM HTTP");
    }

    #[test]
    fn port_mapping_equality() {
        let m1 = PortMapping {
            internal_port: 8080,
            external_port: 8080,
            protocol: "TCP".into(),
            description: "test".into(),
        };
        let m2 = m1.clone();
        assert_eq!(m1, m2);
    }
}
