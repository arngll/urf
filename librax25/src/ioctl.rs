// SPDX-License-Identifier: ISC

use std::ops::RangeInclusive;

use libc::{c_int, c_ulong, ifreq};
use rax25_wire::ioctl::{self, Shape, TIOCINQ, TIOCOUTQ};
use rax25_wire::{Family, Kind, Name};

use crate::errno::Errno;
use crate::owner::Owner;
use crate::service::Answer;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::interface;

const FAMILIES: [Family; 3] = [Family::Ax25, Family::Netrom, Family::Rose];
const ADDRESS_AND_METRIC: RangeInclusive<c_ulong> = libc::SIOCGIFADDR..=libc::SIOCSIFMETRIC;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Kernel,
    Refused,
    Interface,
    InterfaceList,
    NextFrameLength,
    SendBufferSpace,
    Ours(Shape),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Made(Target),
    NeedsDomain,
    NeedsOwner,
}

fn choose(request: c_ulong) -> Choice {
    match request {
        libc::SIOCGIFCONF => Choice::Made(Target::InterfaceList),
        libc::SIOCSIFADDR => Choice::NeedsDomain,
        _ if ioctl::interface(request).is_some() => Choice::Made(Target::Interface),
        _ if socket_answers(request) => Choice::NeedsOwner,
        _ => Choice::Made(Target::Kernel),
    }
}

fn socket_answers(request: c_ulong) -> bool {
    matches!(request, TIOCINQ | TIOCOUTQ)
        || ADDRESS_AND_METRIC.contains(&request)
        || FAMILIES.iter().any(|&family| ioctl::socket(family, request).is_some())
}

fn choose_on(owner: Owner, request: c_ulong) -> Target {
    match owner {
        Owner::Ours(name) => choose_on_ours(name, request),
        Owner::Kernel => Target::Kernel,
    }
}

fn choose_on_ours(name: Name, request: c_ulong) -> Target {
    match (name.family, request) {
        (_, TIOCINQ) if name.kind == Kind::Stream => Target::Kernel,
        (_, TIOCINQ) => Target::NextFrameLength,
        (Family::Packet, _) => Target::Kernel,
        (_, TIOCOUTQ) => Target::SendBufferSpace,
        _ if ADDRESS_AND_METRIC.contains(&request) => Target::Refused,
        _ => ioctl::socket(name.family, request).map_or(Target::Kernel, Target::Ours),
    }
}

fn frame_length(peeked: Result<usize, Errno>) -> Result<c_int, Errno> {
    match peeked {
        Ok(length) => Ok(length as c_int),
        Err(Errno(libc::EAGAIN)) => Ok(0),
        Err(errno) => Err(errno),
    }
}

fn free_space(send_buffer: c_int, unsent: c_int) -> c_int {
    (send_buffer - unsent).max(0)
}

fn whole_entries(given: c_int, kernels: c_int) -> usize {
    let room = usize::try_from(given - kernels).unwrap_or(0);
    room - room % size_of::<ifreq>()
}

fn result_of(answer: &Answer, shape: Shape) -> Result<c_int, Errno> {
    if answer.data_length > shape.copied_out {
        return Err(Errno(libc::EPROTO));
    }
    answer.result()
}
