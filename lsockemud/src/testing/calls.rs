// SPDX-License-Identifier: ISC

use rax25_wire::Call;

pub(crate) fn bind(address: Vec<u8>) -> Call {
    Call::Bind { address }
}

pub(crate) fn connect(address: Vec<u8>) -> Call {
    Call::Connect { nonblocking: false, address }
}

pub(crate) fn connect_nonblocking(address: Vec<u8>) -> Call {
    Call::Connect { nonblocking: true, address }
}

pub(crate) fn listen(backlog: i32) -> Call {
    Call::Listen { backlog }
}

pub(crate) fn getsockopt(level: i32, name: i32, length: u32) -> Call {
    Call::GetSockOpt { level, name, length }
}

pub(crate) fn set_error(errno: i32) -> Call {
    Call::SetError { errno }
}

pub(crate) fn ioctl(request: u64, argument: &[u8]) -> Call {
    Call::Ioctl { request, argument: argument.to_vec() }
}
