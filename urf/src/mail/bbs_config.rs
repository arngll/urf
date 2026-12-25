// SPDX-License-Identifier: ISC

//! BBS configuration.

/// Configuration for the BBS subsystem.
///
/// The presence of `BbsConfig` indicates the BBS is enabled; there is no
/// separate `enabled` flag.
#[derive(Clone, Default)]
pub struct BbsConfig {
    /// Address of the talk service, where the `O` command reaches a
    /// person.  `None` when the station runs no talk service; `O` then
    /// says so instead of placing a call.
    pub operator: Option<crate::station::Id>,
    pub isp_gateway: bool,
}

impl BbsConfig {
    /// Build BBS configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &crate::config::Config) -> Option<Self> {
        let mail = config.mail()?;
        Some(Self { operator: mail.operator, isp_gateway: config.isp.is_some() })
    }
}
