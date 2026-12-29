// SPDX-License-Identifier: ISC

mod calls;
mod circuit;
mod client_socket;
mod clients;
mod descriptor;
mod descriptor_socket;
mod dialing;
mod endpoint;
mod handed;
mod identity;
mod names;
mod outbox;
mod ringing;
pub(crate) mod rings;
pub(crate) mod route;
mod service;
mod serving;
mod shelf;

pub(crate) use client_socket::ClientSocket;
pub(crate) use service::{Service, Timers};
pub(crate) use serving::serve_control;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Number(pub(crate) u64);

impl std::fmt::Display for Number {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    NotRegistered,
    UnknownDescriptor,
    StaleInstance,
    Ended,
    NotLive,
    AlreadyOpen,
    NoDescriptorSocket,
    NoRoom,
}

impl Refused {
    fn said(self) -> (packet_api::v1::ErrorReason, &'static str) {
        use packet_api::v1::ErrorReason;
        match self {
            Refused::NotRegistered => (ErrorReason::NotRegistered, "the request names no client"),
            Refused::UnknownDescriptor => (ErrorReason::UnknownDescriptor, "no such object"),
            Refused::StaleInstance => {
                (ErrorReason::StaleInstance, "a descriptor of an earlier instance")
            }
            Refused::Ended => (ErrorReason::Ended, "the object has ended"),
            Refused::AlreadyOpen => (ErrorReason::AlreadyOpen, "its stream is open already"),
            Refused::NoDescriptorSocket => {
                (ErrorReason::NoDescriptorSocket, "the client has no descriptor socket")
            }
            Refused::NoRoom => (ErrorReason::NoRoom, "no more descriptors can be passed now"),
            Refused::NotLive => {
                (ErrorReason::NotLive, "only a link's setup can settle an option given")
            }
        }
    }
}

impl From<Refused> for tonic::Status {
    fn from(refused: Refused) -> Self {
        let (reason, why) = refused.said();
        urf::packet::status::refused(reason, why)
    }
}

#[cfg(test)]
mod tests;
