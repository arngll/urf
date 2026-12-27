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
    pub operator: Option<urf::station::Id>,
    pub gateway: Option<urf_mail::Gateway>,
}

impl BbsConfig {
    /// Build BBS configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &urf_config::Config) -> Option<Self> {
        let mail = config.mail()?;
        Some(Self { operator: mail.operator, gateway: config.internet_gateway() })
    }
}
