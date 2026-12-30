// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Reply};
use rustix::io::Errno;
use urf::packet::calls;

use super::calls::getsockopt;
use super::interfaces;
use crate::associations::Association;
use crate::socket::{Answer, CallDecision, Connection, Decision, Privilege};

pub(crate) fn decide<S: Connection>(socket: &mut S, call: Call) -> Decision<S> {
    socket.decide(call, Association::AnyAddress, Privilege::Unprivileged, &interfaces())
}

pub(crate) fn int<S: Connection>(socket: &mut S, level: i32, name: i32) -> Decision<S> {
    decide(socket, getsockopt(level, name, 4))
}

pub(crate) fn refused<S: Connection>(errno: Errno) -> Decision<S> {
    Decision::Reply(Reply::Failed { errno: errno.raw_os_error() })
}

pub(crate) fn done<S: Connection>(data: &[u8]) -> Decision<S> {
    Decision::Reply(Reply::Done { result: 0, data: data.to_vec() })
}

pub(crate) fn answered<S: Connection>(
    socket: &S,
    caller: &<S::Protocol as calls::Protocol>::Caller,
    waiting: u32,
) -> Answer<S> {
    match socket.decide_call(caller, waiting, &interfaces()) {
        CallDecision::Answer(answer) => *answer,
        CallDecision::Refuse => panic!("the call was refused"),
    }
}
