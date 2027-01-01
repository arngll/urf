// SPDX-License-Identifier: ISC

use std::fmt::Debug;

use packet_api::v1;
use proptest::prelude::*;
use proptest::sample::Index;
use prost::Message;

use super::strategy::*;
use crate::packet::calls::{Ax25, Netrom, Rose};

fn comes_back<T, M>(value: T) -> Result<(), TestCaseError>
where
    T: Clone + Debug + PartialEq + TryFrom<M, Error: Debug + PartialEq>,
    M: Message + Default + From<T>,
{
    let sent = M::from(value.clone()).encode_to_vec();
    let read = M::decode(sent.as_slice()).expect("what was encoded decodes");
    prop_assert_eq!(T::try_from(read), Ok(value));
    Ok(())
}

fn parses_or_is_refused<T, M>(value: T, at: Index, byte: u8) -> Result<(), TestCaseError>
where
    T: Clone + Debug + PartialEq + TryFrom<M, Error: Debug + PartialEq>,
    M: Message + Default + From<T>,
{
    let mut sent = M::from(value).encode_to_vec();
    if !sent.is_empty() {
        let at = at.index(sent.len());
        sent[at] = byte;
    }
    if let Some(parsed) = parsed::<T, M>(&sent) {
        let written = M::from(parsed).encode_to_vec();
        let again = parsed_again::<T, M>(&written);
        prop_assert_eq!(again, Some(written));
    }
    Ok(())
}

fn parsed<T, M>(bytes: &[u8]) -> Option<T>
where
    T: TryFrom<M>,
    M: Message + Default,
{
    M::decode(bytes).ok().and_then(|message| T::try_from(message).ok())
}

fn parsed_again<T, M>(bytes: &[u8]) -> Option<Vec<u8>>
where
    T: TryFrom<M>,
    M: Message + Default + From<T>,
{
    parsed::<T, M>(bytes).map(|value| M::from(value).encode_to_vec())
}

macro_rules! messages {
    ($($name:ident: $strategy:expr => $message:ty;)+) => {$(
        mod $name {
            use super::*;

            proptest! {
                #![proptest_config(ProptestConfig::with_cases(1024))]

                #[test]
                fn comes_back(value in $strategy) {
                    super::comes_back::<_, $message>(value)?;
                }

                #[test]
                fn altered_parses_or_is_refused(
                    value in $strategy,
                    at in any::<Index>(),
                    byte in any::<u8>(),
                ) {
                    super::parses_or_is_refused::<_, $message>(value, at, byte)?;
                }
            }
        }
    )+};
}

messages! {
    ax25_bind: any_bind::<Ax25>() => v1::ax25::Bind;
    ax25_bound: any_bound::<Ax25>() => v1::ax25::Bound;
    ax25_listen_event: any_listen_event::<Ax25>() => v1::ax25::ListenEvent;
    ax25_answer: any_answer::<Ax25>() => v1::ax25::Answer;
    ax25_answered: any_outcome::<Ax25>() => v1::ax25::Answered;
    ax25_reject: any_reject::<Ax25>() => v1::ax25::Reject;
    ax25_connect_request: any_connect_request::<Ax25>() => v1::ax25::ConnectRequest;
    ax25_connect_event: any_connect_event::<Ax25>() => v1::ax25::ConnectEvent;
    ax25_abort: any_abort::<Ax25>() => v1::ax25::Abort;
    ax25_attach_request: any_attach_request::<Ax25>() => v1::ax25::AttachRequest;
    ax25_attach_event: any_attach_event::<Ax25>() => v1::ax25::AttachEvent;
    ax25_send: any_ax25_send() => v1::ax25::Send;
    ax25_send_raw: any_ax25_send_raw() => v1::ax25::SendRaw;
    ax25_test_request: any_ax25_test() => v1::ax25::TestRequest;
    ax25_test_reply: any_ax25_tested() => v1::ax25::TestReply;
    ax25_query_request: any_ax25_query() => v1::ax25::QueryRequest;
    ax25_query_reply: any_ax25_queried() => v1::ax25::QueryReply;
    netrom_bind: any_bind::<Netrom>() => v1::netrom::Bind;
    netrom_bound: any_bound::<Netrom>() => v1::netrom::Bound;
    netrom_listen_event: any_listen_event::<Netrom>() => v1::netrom::ListenEvent;
    netrom_answer: any_answer::<Netrom>() => v1::netrom::Answer;
    netrom_answered: any_outcome::<Netrom>() => v1::netrom::Answered;
    netrom_reject: any_reject::<Netrom>() => v1::netrom::Reject;
    netrom_connect_request: any_connect_request::<Netrom>() => v1::netrom::ConnectRequest;
    netrom_connect_event: any_connect_event::<Netrom>() => v1::netrom::ConnectEvent;
    netrom_abort: any_abort::<Netrom>() => v1::netrom::Abort;
    netrom_attach_request: any_attach_request::<Netrom>() => v1::netrom::AttachRequest;
    netrom_attach_event: any_attach_event::<Netrom>() => v1::netrom::AttachEvent;
    netrom_send: any_datagram() => v1::netrom::Send;
    rose_bind: any_bind::<Rose>() => v1::rose::Bind;
    rose_bound: any_bound::<Rose>() => v1::rose::Bound;
    rose_listen_event: any_listen_event::<Rose>() => v1::rose::ListenEvent;
    rose_answer: any_answer::<Rose>() => v1::rose::Answer;
    rose_answered: any_outcome::<Rose>() => v1::rose::Answered;
    rose_reject: any_reject::<Rose>() => v1::rose::Reject;
    rose_connect_request: any_connect_request::<Rose>() => v1::rose::ConnectRequest;
    rose_connect_event: any_connect_event::<Rose>() => v1::rose::ConnectEvent;
    rose_abort: any_abort::<Rose>() => v1::rose::Abort;
    rose_attach_request: any_attach_request::<Rose>() => v1::rose::AttachRequest;
    rose_attach_event: any_attach_event::<Rose>() => v1::rose::AttachEvent;
    arngll_bind: any_arngll_bind() => v1::arngll::Bind;
    arngll_bound: any_arngll_bound() => v1::arngll::Bound;
    arngll_listen_event: any_arngll_listen_event() => v1::arngll::ListenEvent;
    arngll_send: any_arngll_send() => v1::arngll::Send;
    monitor_request: any_watch() => v1::MonitorRequest;
    monitor_event: any_monitor_event() => v1::MonitorEvent;
    register_reply: any_registered() => v1::RegisterReply;
    configure_request: any_configure() => v1::ConfigureRequest;
    configuration_reply: any_configuration() => v1::ConfigurationReply;
    neighbor: any_neighbor() => v1::Neighbor;
    neighbor_remove_request: any_neighbor_remove() => v1::NeighborRemoveRequest;
    neighbor_status: any_neighbor_status() => v1::NeighborStatus;
    rose_far_end: any_far_end() => v1::rose::FarEnd;
    route_add_request: any_route_add() => v1::RouteAddRequest;
    route_remove_request: any_route_remove() => v1::RouteRemoveRequest;
    route_stat_reply: any_routes() => v1::RouteStatReply;
    info_reply: any_info() => v1::InfoReply;
    port: any_port() => v1::Port;
    objects_reply: any_objects() => v1::ObjectsReply;
}
