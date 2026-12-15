// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use tonic::{Code, Status};

use super::Refused;

#[test]
fn a_refusal_is_the_status_the_interface_gives_it() {
    let expected = [
        (Refused::NotRegistered, ErrorReason::NotRegistered, Code::FailedPrecondition),
        (Refused::StaleInstance, ErrorReason::StaleInstance, Code::FailedPrecondition),
        (Refused::UnknownDescriptor, ErrorReason::UnknownDescriptor, Code::NotFound),
        (Refused::Forgotten, ErrorReason::Forgotten, Code::NotFound),
    ];
    for (refused, reason, code) in expected {
        let status = Status::from(refused);
        assert_eq!((urf::wire::status::reason(&status), status.code()), (Some(reason), code));
    }
}
