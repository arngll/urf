// SPDX-License-Identifier: ISC

use std::collections::HashMap;

use terminal_api::v1::ErrorReason;
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};

const DOMAIN: &str = "terminal.v1";

pub(super) fn status(code: Code, reason: ErrorReason, message: impl Into<String>) -> Status {
    let reason = reason.as_str_name().trim_start_matches("ERROR_REASON_");
    Status::with_error_details(
        code,
        message,
        ErrorDetails::with_error_info(reason, DOMAIN, HashMap::<String, String>::new()),
    )
}

pub(super) fn malformed(why: &urf::terminal::wire::Malformed) -> Status {
    status(Code::InvalidArgument, ErrorReason::Malformed, why.to_string())
}

pub(super) fn unknown() -> Status {
    status(Code::NotFound, ErrorReason::UnknownDescriptor, "no such object")
}

pub(super) fn in_use(address: std::net::SocketAddr) -> Status {
    status(Code::AlreadyExists, ErrorReason::InUse, format!("{address} is already listened on"))
}

pub(super) fn cannot_serve(why: String) -> Status {
    status(Code::FailedPrecondition, ErrorReason::CannotServe, why)
}

pub(super) fn not_attached_first() -> Status {
    status(
        Code::FailedPrecondition,
        ErrorReason::NotAttachedFirst,
        "attach names the session first",
    )
}

pub(super) fn not_waiting() -> Status {
    status(Code::FailedPrecondition, ErrorReason::NotWaiting, "the session is not waiting")
}

pub(super) fn replaced() -> Status {
    status(Code::Aborted, ErrorReason::Replaced, "a newer Calls took over")
}
