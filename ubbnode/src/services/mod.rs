// SPDX-License-Identifier: ISC

//! Service tasks: chat, mail forwarding, mail maintenance.

pub mod beacon;
pub mod chat;
pub mod convers;
pub mod heard;
pub mod mail_timer;
pub mod mheard;

/// Optional service handles — present when the service is configured.
#[derive(Clone, Default)]
pub struct ServiceHandles {
    pub forward: Option<crate::forward::service::ForwardHandle>,
    pub chat: Option<chat::Handle>,
    pub convers: Option<convers::Handle>,
    pub aprs: Option<crate::aprs::client::Client>,
    pub bbs_config: Option<crate::mail::BbsConfig>,
}

impl ServiceHandles {
    /// The forward task and the BBS configuration, when both are there:
    /// a BBS that cannot route what it is given would swallow mail.
    pub(crate) fn bbs(
        &self,
    ) -> Option<(crate::forward::service::ForwardHandle, crate::mail::BbsConfig)> {
        self.forward.clone().zip(self.bbs_config.clone())
    }
}
