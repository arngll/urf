// SPDX-License-Identifier: ISC

//! UPnP port mapping via IGD (Internet Gateway Device) protocol.
//!
//! Discovers the local gateway and adds/removes port mappings for the
//! node's TCP services (HTTP, telnet, AGW, etc.) at startup/shutdown.
//! Uses the `igd-next` crate for real SSDP discovery and SOAP calls.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use igd_next::aio::Gateway;
use igd_next::aio::tokio::{self as igd_aio, Tokio};
use igd_next::{PortMappingProtocol, SearchOptions};
use tokio_util::sync::CancellationToken;

use urf::types::config::services::ServicesConfig;
use urf::types::port;
use urf::types::station;

/// Default lease duration in seconds (1 hour). An infinite lease (0) would
/// be rejected by many consumer gateways, so 3600 is safer.  Callers
/// must re-add mappings via [`Mapped::renew`] before this elapses.
pub(crate) const DEFAULT_LEASE_SECS: u32 = 3600;

/// Discovery timeout for SSDP search.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// A UPnP port mapping request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mapping {
    pub port: port::Num,
    pub protocol: PortMappingProtocol,
    /// Description for the mapping.
    pub description: String,
}

pub(crate) fn mappings(
    services: &ServicesConfig,
    node: &station::Id,
    local: IpAddr,
) -> Vec<Mapping> {
    let listeners = [
        ("HTTP", services.http.as_ref().map(|http| &http.tcp)),
        ("Telnet", services.telnet.as_ref().map(|telnet| &telnet.tcp)),
    ];
    let mut mappings: Vec<Mapping> = Vec::new();
    for (name, bindings) in listeners {
        for binding in bindings.into_iter().flat_map(|tcp| tcp.iter()) {
            let ip = binding.addr.ip();
            let reachable = ip.is_unspecified() || ip == local;
            if let Some(port) = port::Num::new(binding.addr.port())
                && reachable
                && !mappings.iter().any(|m| m.port == port)
            {
                mappings.push(Mapping {
                    port,
                    protocol: PortMappingProtocol::TCP,
                    description: format!("{node} {name}"),
                });
            }
        }
    }
    mappings
}

pub async fn run(services: ServicesConfig, node: station::Id, cancel: CancellationToken) {
    log::info!("UPnP: searching for IGD gateway...");
    let mut options = SearchOptions::default();
    options.timeout = Some(DISCOVERY_TIMEOUT);
    let gateway = match igd_aio::search_gateway(options).await {
        Ok(gateway) => gateway,
        Err(e) => {
            log::warn!("UPnP: gateway discovery failed: {e}");
            return;
        }
    };
    log::info!("UPnP: found gateway at {}", gateway.addr);
    let local = match local_ip_toward(gateway.addr).await {
        Ok(local) => local,
        Err(e) => {
            log::warn!("UPnP: no route to the gateway at {}: {e}", gateway.addr);
            return;
        }
    };
    let requested = mappings(&services, &node, local);
    if requested.is_empty() {
        return;
    }
    match gateway.get_external_ip().await {
        Ok(ip) => log::info!("UPnP: external IP is {ip}"),
        Err(e) => log::warn!("UPnP: could not get external IP: {e}"),
    }

    let mapped = Mapped::add(gateway, local, requested).await;
    let renew_interval = Duration::from_secs(u64::from(DEFAULT_LEASE_SECS / 2));
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(renew_interval) => mapped.renew().await,
        }
    }
    mapped.release().await;
}

async fn local_ip_toward(gateway: SocketAddr) -> std::io::Result<IpAddr> {
    let unspecified: SocketAddr = match gateway {
        SocketAddr::V4(_) => "0.0.0.0:0".parse().unwrap(),
        SocketAddr::V6(_) => "[::]:0".parse().unwrap(),
    };
    let socket = tokio::net::UdpSocket::bind(unspecified).await?;
    socket.connect(gateway).await?;
    Ok(socket.local_addr()?.ip())
}

pub(crate) struct Mapped {
    gateway: Gateway<Tokio>,
    local: IpAddr,
    mappings: Vec<Mapping>,
}

impl Mapped {
    pub(crate) async fn add(
        gateway: Gateway<Tokio>,
        local: IpAddr,
        requested: Vec<Mapping>,
    ) -> Self {
        let mut mapped = Self { gateway, local, mappings: Vec::new() };
        for mapping in requested {
            log::info!(
                "UPnP: mapping {} {} ext:{} -> {}",
                mapping.protocol,
                mapping.description,
                mapping.port,
                mapped.local_addr(&mapping),
            );
            match mapped.add_port(&mapping).await {
                Ok(()) => {
                    log::info!(
                        "UPnP: successfully mapped {} ext:{}",
                        mapping.description,
                        mapping.port
                    );
                    mapped.mappings.push(mapping);
                }
                Err(e) => {
                    log::warn!(
                        "UPnP: failed to map {} ext:{}: {e}",
                        mapping.description,
                        mapping.port
                    );
                }
            }
        }
        log::info!("UPnP: {} mapped", mapped.mappings.len());
        mapped
    }

    fn local_addr(&self, mapping: &Mapping) -> SocketAddr {
        SocketAddr::new(self.local, mapping.port.get())
    }

    async fn add_port(&self, mapping: &Mapping) -> Result<(), igd_next::AddPortError> {
        self.gateway
            .add_port(
                mapping.protocol,
                mapping.port.get(),
                self.local_addr(mapping),
                DEFAULT_LEASE_SECS,
                &mapping.description,
            )
            .await
    }

    /// Renew UPnP port mappings (call periodically, e.g. every 30 minutes).
    ///
    /// Simply re-adds the mappings with a fresh lease duration.
    pub(crate) async fn renew(&self) {
        for mapping in &self.mappings {
            if let Err(e) = self.add_port(mapping).await {
                log::warn!(
                    "UPnP renew: failed to renew {} ext:{}: {e}",
                    mapping.description,
                    mapping.port
                );
            }
        }
    }

    /// Remove UPnP port mappings (cleanup on shutdown).
    ///
    /// Best-effort: logs errors but does not propagate them.
    pub(crate) async fn release(self) {
        for mapping in &self.mappings {
            log::info!(
                "UPnP: removing {} {} ext:{}",
                mapping.protocol,
                mapping.description,
                mapping.port
            );
            if let Err(e) = self.gateway.remove_port(mapping.protocol, mapping.port.get()).await {
                log::warn!(
                    "UPnP: failed to remove {} ext:{}: {e}",
                    mapping.description,
                    mapping.port
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::types::config::HttpConfig;
    use urf::types::config::TelnetConfig;
    use urf::types::config::services::Bindings;
    use urf::types::config::services::TcpBinding;

    fn binding(addr: &str) -> TcpBinding {
        TcpBinding { addr: addr.parse().unwrap(), tls: None }
    }

    fn services(http: Vec<TcpBinding>, telnet: Vec<TcpBinding>) -> ServicesConfig {
        ServicesConfig {
            http: Bindings::new(http).map(|tcp| HttpConfig { tcp, rhp_enabled: false }),
            telnet: Bindings::new(telnet)
                .map(|tcp| TelnetConfig { tcp, transmit: urf::types::config::Transmit::default() }),
            ..Default::default()
        }
    }

    fn tcp(port: u16, description: &str) -> Mapping {
        Mapping {
            port: port::Num::new(port).unwrap(),
            protocol: PortMappingProtocol::TCP,
            description: description.into(),
        }
    }

    #[test]
    fn a_listener_on_an_ephemeral_port_has_no_port_to_map_yet() {
        let services = services(vec![TcpBinding::any(0)], vec![TcpBinding::any(8010)]);
        assert_eq!(
            mappings(&services, &urf::test_util::test_call(), "192.0.2.1".parse().unwrap()),
            [tcp(8010, "N7LEM Telnet")]
        );
    }

    #[test]
    fn every_http_and_telnet_listener_on_any_address_is_mapped_by_port() {
        let services = services(
            vec![TcpBinding::any(8080), TcpBinding::any(8443)],
            vec![TcpBinding::any(8010)],
        );
        assert_eq!(
            mappings(&services, &urf::test_util::test_call(), "192.0.2.1".parse().unwrap()),
            [tcp(8080, "N7LEM HTTP"), tcp(8443, "N7LEM HTTP"), tcp(8010, "N7LEM Telnet")]
        );
    }

    #[test]
    fn a_listener_bound_away_from_the_gateway_is_not_mapped_and_a_port_is_mapped_once() {
        let services = services(
            vec![],
            vec![binding("127.0.0.1:8010"), binding("192.0.2.1:8010"), binding("192.0.2.1:8011")],
        );
        assert_eq!(
            mappings(&services, &urf::test_util::test_call(), "192.0.2.1".parse().unwrap()),
            [tcp(8010, "N7LEM Telnet"), tcp(8011, "N7LEM Telnet")]
        );
        assert_eq!(
            mappings(&services, &urf::test_util::test_call(), "192.0.2.2".parse().unwrap()),
            []
        );
    }

    #[test]
    fn no_listeners_means_nothing_to_map() {
        assert_eq!(
            mappings(
                &ServicesConfig::default(),
                &urf::test_util::test_call(),
                "192.0.2.1".parse().unwrap()
            ),
            []
        );
    }
}
