// SPDX-License-Identifier: ISC

use messagesd_client::Refusal;
use messagesd_client::forward::Rejection;
use tonic::Code;
use urf::calls;
use urf_mail::message;

use super::*;

#[test]
fn a_store_that_failed_is_an_internal_error_with_the_words_of_the_store() {
    let status = of_store(&store::Error::Store(StoreError::Gone));
    assert_eq!((status.code(), status.message()), (Code::Internal, "the store's thread is gone"));
}

#[test]
fn the_forward_task_fails_with_the_words_of_its_store_or_of_userd_or_as_unavailable_when_it_ends() {
    let no_reply = userd_client::Error::Call(calls::Error::NoReply(calls::WITHIN));
    for (failed, code, message) in [
        (
            forward::Error::from(store::Error::Store(StoreError::Gone)),
            Code::Internal,
            "the store's thread is gone",
        ),
        (
            forward::Error::from(routing::Error::Store(StoreError::Gone)),
            Code::Internal,
            "the store's thread is gone",
        ),
        (
            forward::Error::from(routing::Error::Userd(no_reply)),
            Code::Internal,
            "userd: no reply within 30s",
        ),
        (forward::Error::Gone, Code::Unavailable, "forward task gone"),
    ] {
        let status = of_forward(&failed);
        assert_eq!((status.code(), status.message()), (code, message));
    }
}

#[test]
fn a_refusal_of_the_store_is_the_same_refusal_from_the_forward_task() {
    let refused = || store::Error::Refused(Refusal::NotFound(message::Id(3)));
    let answered = wire::error(of_forward(&forward::Error::from(refused())));
    assert_eq!(of_store(&refused()).code(), Code::NotFound);
    assert!(
        matches!(answered, messagesd_client::Error::Refused(Refusal::NotFound(message::Id(3)))),
        "{answered:?}"
    );
}

#[test]
fn a_duplicate_bid_in_the_store_is_a_rejection_for_that_reason() {
    let bid = message::Bid::new("1_N7LEM").unwrap();
    let rejection =
        Rejection::<store::Error>::from(store::Error::Refused(Refusal::DuplicateBid(bid)));
    assert!(matches!(rejection, Rejection::DuplicateBid(_)), "{rejection:?}");
}
