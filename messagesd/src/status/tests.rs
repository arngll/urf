// SPDX-License-Identifier: ISC

use messagesd_client::Refusal;
use tonic::Code;
use urf_mail::message;

use super::*;

#[test]
fn a_store_that_failed_is_an_internal_error_with_the_words_of_the_store() {
    let status = of_store(&store::Error::Store(StoreError::Gone));
    assert_eq!((status.code(), status.message()), (Code::Internal, "the store's thread is gone"));
}

#[test]
fn the_forward_task_answers_as_messagesd_does_when_its_store_or_userd_fails() {
    let no_reply = || userd_client::Error::Call(calls::Error::NoReply(calls::WITHIN));
    for (answered, message) in [
        (Error::from(store::Error::Store(StoreError::Gone)), "the store's thread is gone"),
        (Error::from(routing::Error::Store(StoreError::Gone)), "the store's thread is gone"),
        (Error::from(routing::Error::Userd(no_reply())), "userd: no reply within 30s"),
    ] {
        assert_eq!(answered.to_string(), format!("messagesd: {message}"));
        let status = of_answer(&answered);
        assert_eq!((status.code(), status.message()), (Code::Internal, message));
    }
}

#[test]
fn a_refusal_of_the_store_is_the_same_refusal_in_the_answer_of_the_forward_task() {
    let refused = store::Error::Refused(Refusal::NotFound(message::Id(3)));
    assert_eq!(of_store(&refused).code(), Code::NotFound);
    let answered = Error::from(refused);
    assert!(matches!(answered, Error::Refused(Refusal::NotFound(message::Id(3)))), "{answered:?}");
    assert_eq!(of_answer(&answered).code(), Code::NotFound);
}

#[test]
fn a_duplicate_bid_in_the_store_is_a_rejection_for_that_reason() {
    let bid = message::Bid::new("1_N7LEM").unwrap();
    let rejection = Rejection::from(store::Error::Refused(Refusal::DuplicateBid(bid)));
    assert!(matches!(rejection, Rejection::DuplicateBid(_)), "{rejection:?}");
}
