// SPDX-License-Identifier: ISC

use kdl::KdlDocument;
use urf::dial::SocketPath;
use urf::kdl::{Error, kdl_node, required, socket_path};

pub(crate) use urf::config::lsockemud::{
    Address, Addressing, Config, Erratum, Interface, Neighbors, User,
};

pub(crate) fn control(stanza: &KdlDocument) -> Result<SocketPath, Error> {
    Ok(socket_path(required(kdl_node(stanza, "control"), "control")?, "control")?)
}

#[cfg(test)]
mod tests;
