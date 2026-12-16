// SPDX-License-Identifier: ISC

use super::*;
use crate::wire::status::refused;

#[test]
fn a_status_is_a_lost_connection_a_lost_registration_a_forgotten_object_or_a_refusal() {
    let cases = [
        (ErrorReason::NotRegistered, Fault::Unregistered),
        (ErrorReason::StaleInstance, Fault::Unregistered),
        (ErrorReason::UnknownDescriptor, Fault::Forgotten),
        (ErrorReason::Forgotten, Fault::Forgotten),
        (ErrorReason::Stopping, Fault::Lost),
        (ErrorReason::Malformed, Fault::Refused),
        (ErrorReason::InUse, Fault::Refused),
    ];
    for (reason, fault) in cases {
        assert_eq!(Fault::from(&refused(reason, "")), fault, "{reason:?}");
    }
    assert_eq!(Fault::from(&Status::unknown("transport error")), Fault::Lost);
    assert_eq!(Fault::from(&Status::unimplemented("")), Fault::Refused);
}
