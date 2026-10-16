// SPDX-License-Identifier: ISC

//! Service tasks: chat, mail forwarding, mail maintenance.

/// Optional service handles — present when the service is configured.
#[derive(Clone, Default)]
pub struct ServiceHandles {
    pub forward: Option<urf::mail::forward::Handle>,
    pub bus: Option<urf::station::bus::Bus>,
    pub aprs: Option<urf::aprs::client::Client>,
    pub bbs_config: Option<urf::mail::BbsConfig>,
}

impl ServiceHandles {
    /// The forward task and the BBS configuration, when both are there:
    /// a BBS that cannot route what it is given would swallow mail.
    pub(crate) fn bbs(&self) -> Option<(urf::mail::forward::Handle, urf::mail::BbsConfig)> {
        self.forward.clone().zip(self.bbs_config.clone())
    }

    pub(crate) fn chat(&self, config: &urf::config::Config) -> Option<urf::station::bus::Bus> {
        config.services.as_ref()?.chat.as_ref()?;
        self.bus.clone()
    }

    pub(crate) fn convers(&self, config: &urf::config::Config) -> Option<urf::station::bus::Bus> {
        config.services.as_ref()?.convers.as_ref()?;
        self.bus.clone()
    }
}
