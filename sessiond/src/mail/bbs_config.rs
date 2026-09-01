// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! BBS configuration.

use std::path::PathBuf;
use std::time::Duration;

use crate::mail::filters::FilterConfig;

/// Configuration for the BBS subsystem.
///
/// The presence of `BbsConfig` indicates the BBS is enabled; there is no
/// separate `enabled` flag.
#[derive(Clone)]
pub struct BbsConfig {
    pub data_dir: PathBuf,
    pub sysop_calls: Vec<String>,
    /// OTP keyphrase for AUTH command (`None` = OTP disabled).
    pub otp_keyphrase: Option<String>,
    /// Message filtering configuration.
    pub filter_config: FilterConfig,
    /// Idle timeout for BBS sessions.
    pub session_timeout: Duration,
}

impl BbsConfig {
    /// Build BBS configuration from station config.
    ///
    /// Returns `None` if `mail` is `None` (BBS disabled).
    pub fn from_station_config(config: &crate::types::config::StationConfig) -> Option<Self> {
        let mail = config.mail.as_ref()?;
        let filter_config = FilterConfig::from_mail_config(mail);
        Some(Self {
            data_dir: PathBuf::from(&mail.data_dir),
            sysop_calls: mail.sysop_calls.iter().map(|c| c.to_string()).collect(),
            otp_keyphrase: mail.otp_keyphrase.clone(),
            filter_config,
            session_timeout: Duration::from_secs(30 * 60),
        })
    }
}
