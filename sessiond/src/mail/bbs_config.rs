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
    pub password_hash: crate::identity::Params,
    pub isp_gateway: bool,
}

impl Default for BbsConfig {
    fn default() -> Self {
        Self {
            data_dir: "./mail".into(),
            otp_keyphrase: None,
            filters: MailFilterConfig::default(),
            session_timeout: Duration::from_secs(30 * 60),
            sysop: crate::mail::sysop::Address::default(),
            operator: None,
            password_hash: crate::identity::Params::DEFAULT,
            isp_gateway: false,
        }
    }
}

impl BbsConfig {
    /// Build BBS configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &crate::types::station::Config) -> Option<Self> {
        let mail = config.mail()?;
        Some(Self {
            data_dir: mail.data_dir.clone(),
            otp_keyphrase: mail.otp_keyphrase.clone(),
            filters: mail.filters.clone(),
            sysop: crate::mail::sysop::Address::from_station_config(config),
            operator: mail.operator.clone(),
            password_hash: config.station.password_hash.clone(),
            isp_gateway: config.isp.is_some(),
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_bbs_config_keeps_mail_where_the_station_does_and_times_out_in_half_an_hour() {
        let config = BbsConfig::default();
        assert_eq!(config.data_dir, PathBuf::from("./mail"));
        assert_eq!(config.session_timeout, Duration::from_secs(30 * 60));
        assert_eq!(config.otp_keyphrase, None);
        assert_eq!(config.operator, None);
    }
}
