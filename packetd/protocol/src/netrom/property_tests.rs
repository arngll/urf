// SPDX-License-Identifier: ISC

//! Round-trip and never-panic properties of the NET/ROM codecs.

use proptest::prelude::*;

use super::frame::Frame;
use super::header::{
    ConnectAckInfo, ConnectRequestInfo, NetworkHeader, NodeAddress, TransportHeader,
};
use super::inp3::{Rif, RttMessage};
use super::routing::Nodes;
use crate::tests::strategy;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_node_address_parses_back(address in strategy::node_address()) {
        prop_assert_eq!(NodeAddress::parse(&address.encode()), Ok(address));
    }

    #[test]
    fn a_network_header_parses_back(header in strategy::network_header()) {
        prop_assert_eq!(NetworkHeader::parse(&header.encode()), Ok(header));
    }

    #[test]
    fn a_transport_header_parses_back(header in strategy::transport_header()) {
        prop_assert_eq!(TransportHeader::parse(&header.encode()), Ok(header));
    }

    #[test]
    fn a_connect_request_parses_back(info in strategy::connect_request()) {
        prop_assert_eq!(ConnectRequestInfo::parse(&info.encode()), Ok(info));
    }

    #[test]
    fn a_connect_ack_parses_back(window in any::<u8>()) {
        let info = ConnectAckInfo { window };
        prop_assert_eq!(ConnectAckInfo::parse(&info.encode()), Ok(info));
    }

    #[test]
    fn a_frame_parses_back(frame in strategy::netrom_frame()) {
        prop_assert_eq!(Frame::parse(&frame.encode()), Ok(frame));
    }

    #[test]
    fn a_frames_transport_reads_back(
        network in strategy::network_header(),
        transport in strategy::transport_header(),
        info in prop::collection::vec(any::<u8>(), 0..236),
    ) {
        let frame = Frame::new(network, &transport, &info);
        prop_assert_eq!(frame.info(), &info[..]);
        prop_assert_eq!(frame.transport(), Ok((transport, bytes::Bytes::from(info))));
    }

    #[test]
    fn a_nodes_broadcast_parses_back(nodes in strategy::nodes()) {
        prop_assert_eq!(Nodes::parse(&nodes.encode()), Ok(nodes));
    }

    #[test]
    fn a_rif_parses_back(rif in strategy::rif()) {
        prop_assert_eq!(Rif::parse(&rif.encode()), Ok(rif));
    }

    #[test]
    fn an_rtt_message_parses_back(message in strategy::rtt_message()) {
        prop_assert_eq!(RttMessage::parse(&message.encode()), Ok(message));
    }

    #[test]
    fn any_bytes_parse_or_are_refused_and_what_parses_displays(
        bytes in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        if let Ok(address) = NodeAddress::parse(&<[u8; 7]>::try_from(&bytes[..bytes.len().min(7)]).unwrap_or([0; 7])) {
            let _ = format!("{address:?}");
        }
        let _ = NetworkHeader::parse(&bytes);
        let _ = TransportHeader::parse(&bytes);
        let _ = ConnectRequestInfo::parse(&bytes);
        let _ = ConnectAckInfo::parse(&bytes);
        if let Ok(frame) = Frame::parse(&bytes) {
            let _ = frame.transport();
        }
        if let Ok(nodes) = Nodes::parse(&bytes) {
            let _ = format!("{nodes:?}");
        }
        if let Ok(rif) = Rif::parse(&bytes) {
            let _ = format!("{rif:?}");
        }
        if let Ok(message) = RttMessage::parse(&bytes) {
            let _ = format!("{message:?}");
        }
    }
}
