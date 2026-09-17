// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-interface](/docs/design/session-interface.md),
//! [session-daemon](/docs/design/session-daemon.md)

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::apps::auth::AuthService;
use crate::types::config::sessions;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct Service {
    auth: AuthService,
}

impl Service {
    pub fn new(auth: AuthService) -> Self {
        Self { auth }
    }
}

pub async fn serve(
    service: Service,
    address: &sessions::Address,
    cancel: CancellationToken,
) -> std::io::Result<JoinHandle<()>> {
    let _ = (service.auth, address, cancel);
    todo!("usrv-h6i.4.1")
}
