// SPDX-License-Identifier: ISC

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Set,
    Get,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Socket,
    Protocol,
}

pub fn layer(access: Access, level: i32, name: i32) -> Layer {
    match (access, level, name) {
        (
            Access::Get,
            libc::SOL_SOCKET,
            libc::SO_ERROR
            | libc::SO_TYPE
            | libc::SO_DOMAIN
            | libc::SO_PROTOCOL
            | libc::SO_ACCEPTCONN,
        ) => Layer::Protocol,
        (_, libc::SOL_SOCKET, _) => Layer::Socket,
        _ => Layer::Protocol,
    }
}
