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
        (ErrorReason::Replaced, Fault::Lost),
        (ErrorReason::Malformed, Fault::Refused),
        (ErrorReason::InUse, Fault::Refused),
    ];
    for (reason, fault) in cases {
        assert_eq!(Fault::from(&refused(reason, "")), fault, "{reason:?}");
    }
    assert_eq!(Fault::from(&Status::unknown("transport error")), Fault::Lost);
    assert_eq!(Fault::from(&Status::unimplemented("")), Fault::Refused);
}

#[tokio::test(start_paused = true)]
async fn packetd_is_waited_for_as_long_as_it_keeps_a_client_and_afresh_once_it_answers() {
    let mut patience =
        Patience { backoff: retrying(), grace: Duration::from_secs(30), since: None };
    let away = Status::unavailable("connection refused");
    for _ in 0..2 {
        let start = Instant::now();
        while patience.wait(&away).await.is_ok() {}
        assert_eq!(start.elapsed(), Duration::from_secs(30));
        let gone = Gone::OutOfReach("connection refused".to_owned());
        assert_eq!(patience.wait(&away).await, Err(gone));
        patience.answered();
    }
}
