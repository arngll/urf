// SPDX-License-Identifier: MIT

//! BBS configuration.

use std::path::PathBuf;
use std::time::Duration;

use crate::types::config::MailFilterConfig;

/// Configuration for the BBS subsystem.
///
/// The presence of `BbsConfig` indicates the BBS is enabled; there is no
/// separate `enabled` flag.
#[derive(Clone)]
pub struct BbsConfig {
    pub data_dir: PathBuf,
    /// OTP keyphrase for AUTH command (`None` = OTP disabled).
    pub otp_keyphrase: Option<String>,
    /// Message filtering configuration.
    pub filters: MailFilterConfig,
    /// Idle timeout for BBS sessions.
    pub session_timeout: Duration,
    pub sysop: crate::mail::sysop::Address,
    /// Where O reaches a person: the address the talk service
    /// answers at.  `None` when the station runs none, and O then
    /// says so rather than placing a call nothing takes.
    pub operator: Option<crate::types::station::Id>,
}

impl BbsConfig {
    /// Build BBS configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &crate::types::station::Config) -> Option<Self> {
        let mail = config.mail()?;
        Some(Self {
            data_dir: PathBuf::from(&mail.data_dir),
            otp_keyphrase: mail.otp_keyphrase.clone(),
            filters: mail.filters.clone(),
            session_timeout: Duration::from_secs(30 * 60),
            sysop: crate::mail::sysop::Address::from_station_config(config),
            operator: mail.operator.clone(),
        })
    }
}
