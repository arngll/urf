// SPDX-License-Identifier: ISC

use std::collections::HashMap;

use packet_api::v1::ErrorReason;
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};

use super::wire::Malformed;

pub const DOMAIN: &str = "packet.v1";
const LARGEST_PACKET: &str = "largest_packet";

const PREFIX: &str = "ERROR_REASON_";

impl From<Malformed> for Status {
    fn from(malformed: Malformed) -> Self {
        field(ErrorReason::Malformed, &malformed)
    }
}

pub fn field(reason: ErrorReason, malformed: &Malformed) -> Status {
    field_with(reason, malformed, HashMap::new())
}

pub fn too_long(malformed: &Malformed, largest: usize) -> Status {
    let largest = [(LARGEST_PACKET.to_owned(), largest.to_string())];
    field_with(ErrorReason::TooLong, malformed, HashMap::from(largest))
}

fn field_with(
    reason: ErrorReason,
    malformed: &Malformed,
    metadata: HashMap<String, String>,
) -> Status {
    let mut details = ErrorDetails::with_bad_request_violation(malformed.field(), malformed.why());
    details.set_error_info(said(reason), DOMAIN, metadata);
    Status::with_error_details(code(reason), malformed.to_string(), details)
}

pub fn refused(reason: ErrorReason, why: impl Into<String>) -> Status {
    let details = ErrorDetails::with_error_info(said(reason), DOMAIN, HashMap::new());
    Status::with_error_details(code(reason), why, details)
}

pub fn reason(status: &Status) -> Option<ErrorReason> {
    let info = status.get_details_error_info()?;
    if info.domain != DOMAIN {
        return None;
    }
    ErrorReason::from_str_name(&format!("{PREFIX}{}", info.reason))
}

pub fn largest_packet(status: &Status) -> Option<usize> {
    if reason(status) != Some(ErrorReason::TooLong) {
        return None;
    }
    status.get_details_error_info()?.metadata.get(LARGEST_PACKET)?.parse().ok()
}

fn said(reason: ErrorReason) -> &'static str {
    let name = reason.as_str_name();
    name.strip_prefix(PREFIX).unwrap_or(name)
}

pub fn code(reason: ErrorReason) -> Code {
    match reason {
        ErrorReason::Unspecified => Code::Unknown,
        ErrorReason::Malformed
        | ErrorReason::NoSuchPort
        | ErrorReason::SourceNotBound
        | ErrorReason::ModeNotOffered
        | ErrorReason::NotLive
        | ErrorReason::NotAttachedFirst
        | ErrorReason::TooLong => Code::InvalidArgument,
        ErrorReason::NotRegistered
        | ErrorReason::AlreadyOpen
        | ErrorReason::StaleInstance
        | ErrorReason::NotConfigured
        | ErrorReason::AddressNotAvailable
        | ErrorReason::NeighborInUse
        | ErrorReason::NoDescriptorSocket => Code::FailedPrecondition,
        ErrorReason::UnknownDescriptor
        | ErrorReason::Ended
        | ErrorReason::NeighborNotFound
        | ErrorReason::RouteNotFound => Code::NotFound,
        ErrorReason::InUse | ErrorReason::AliasInUse => Code::AlreadyExists,
        ErrorReason::ProtocolNotOffered => Code::Unimplemented,
        ErrorReason::NoRoom => Code::ResourceExhausted,
        ErrorReason::Stopping => Code::Unavailable,
        ErrorReason::ConfigurationChanged => Code::Aborted,
    }
}
