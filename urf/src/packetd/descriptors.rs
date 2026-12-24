// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::sync::Arc;

use tokio::sync::Mutex;

use super::calls::Carries;
use crate::dial::SocketPath;
use crate::packet::{DescriptorSocket, Error, Handle, Rung};

pub(super) struct Descriptors {
    client: Handle,
    at: SocketPath,
    socket: Mutex<Arc<DescriptorSocket>>,
}

impl Descriptors {
    pub(super) async fn connect(client: Handle, at: SocketPath) -> Result<Self, Error> {
        let socket = Mutex::new(Arc::new(client.descriptor_socket(&at).await?));
        Ok(Self { client, at, socket })
    }

    async fn open(&self) -> Result<Arc<DescriptorSocket>, Error> {
        let mut socket = self.socket.lock().await;
        if socket.is_closed() {
            *socket = Arc::new(self.client.descriptor_socket(&self.at).await?);
        }
        Ok(Arc::clone(&socket))
    }

    pub(super) async fn hand<P: Carries>(&self, rung: &mut Rung<P>) -> Result<OwnedFd, Error> {
        self.open().await?.hand(rung).await
    }
}
