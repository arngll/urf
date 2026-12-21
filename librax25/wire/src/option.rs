// SPDX-License-Identifier: ISC

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Set,
    Get,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answerer {
    Pair,
    Lsockemud,
}

pub fn answerer(access: Access, level: i32, name: i32) -> Answerer {
    match (access, level, name) {
        (
            Access::Get,
            libc::SOL_SOCKET,
            libc::SO_ERROR
            | libc::SO_TYPE
            | libc::SO_DOMAIN
            | libc::SO_PROTOCOL
            | libc::SO_ACCEPTCONN,
        ) => Answerer::Lsockemud,
        (_, libc::SOL_SOCKET, _) => Answerer::Pair,
        _ => Answerer::Lsockemud,
    }
}
