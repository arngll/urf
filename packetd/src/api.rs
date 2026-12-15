// SPDX-License-Identifier: ISC

mod calls;
mod clients;
mod descriptor;
mod dialing;
mod endpoint;
mod identity;
mod names;
mod outbox;
mod ringing;
mod rings;
mod route;
mod service;
mod shelf;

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
    Forgotten,
    NotLive,
    Unserved,
}

impl From<Refused> for tonic::Status {
    fn from(refused: Refused) -> Self {
        use packet_api::v1::ErrorReason;
        let (reason, why) = match refused {
            Refused::NotRegistered => (ErrorReason::NotRegistered, "the request names no client"),
            Refused::UnknownDescriptor => (ErrorReason::UnknownDescriptor, "no such object"),
            Refused::StaleInstance => {
                (ErrorReason::StaleInstance, "a descriptor of an earlier instance")
            }
            Refused::Forgotten => (ErrorReason::Forgotten, "the object is no longer remembered"),
            Refused::NotLive => {
                (ErrorReason::NotLive, "only a link's setup can settle an option given")
            }
            Refused::Unserved => return tonic::Status::unimplemented("not served yet"),
        };
        urf::wire::status::refused(reason, why)
    }
}

#[cfg(test)]
mod tests;
