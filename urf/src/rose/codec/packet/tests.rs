// SPDX-License-Identifier: ISC

use super::*;
use crate::station::testing::id;

fn seq(value: u8) -> Seq<Mod8> {
    Seq::at(value).unwrap()
}

fn parsed(data: &[u8]) -> Result<Packet, Error> {
    Packet::parse(data).map_err(|refused| refused.error)
}

#[test]
fn the_header_bytes_lay_out_as_x25_draws_them() {
    let byte0 = Byte0::new().with_lci_hi(0xA).with_modulo(MODULO_8).with_q(true);
    assert_eq!(byte0.into_bits(), 0x9A);
    assert_eq!(
        Byte0::from_bits(0x5A),
        Byte0::new().with_lci_hi(0xA).with_modulo(MODULO_8).with_d(true)
    );
    let data = DataByte::new().with_ns(3).with_more(true).with_nr(6);
    assert_eq!(data.into_bits(), 0xD6, "N(R)=6, M, N(S)=3, data marker");
    let rr = SupervisoryByte::new().with_kind(RR).with_nr(7);
    assert_eq!(rr.into_bits(), 0b111_00001);
    assert_eq!(SupervisoryByte::from_bits(0b101_01001).kind(), REJ);
    assert_eq!(SupervisoryByte::from_bits(0b101_01001).nr(), 5);
}

#[test]
fn lci_12_bit() {
    let lci = Lci::try_from(0x123).unwrap();
    assert_eq!(lci.value(), 0x123);
}

#[test]
fn lci_too_large() {
    assert_eq!(Lci::try_from(0x1000), Err(LciTooLarge(0x1000)));
}

#[test]
fn what_rose_does_not_do_is_refused_by_name() {
    assert_eq!(parsed(&[0x50, 0x01, 0x0F]), Err(Error::BadGfi(0x50)));
    assert_eq!(parsed(&[0x50, 0x01, 0x00, 0x41]), Err(Error::DeliveryConfirmation));
    assert_eq!(parsed(&[0x20, 0x01, 0x0F]), Err(Error::Modulo128));
    assert_eq!(parsed(&[0x30, 0x01, 0x0F]), Err(Error::BadGfi(0x30)));
    assert_eq!(parsed(&[0x00, 0x01, 0x0F]), Err(Error::BadGfi(0x00)));
    let mut call = vec![0x10, 0x01, CALL_REQUEST, 0xBB];
    call.extend([0x20, 0x80, 0x93, 0x12, 0x14, 0x20, 0x80, 0x12, 0x34, 0x56]);
    assert_eq!(parsed(&call), Err(Error::AddressLengths(0xBB)));
    call[3] = 0xAA;
    call[5] = 0x8F;
    assert_eq!(parsed(&call), Err(Error::BadCalledAddress));
    call[5] = 0x80;
    call[10] = 0x8F;
    assert_eq!(parsed(&call), Err(Error::BadCallingAddress));
}

#[test]
fn the_type_bytes_are_x25s_and_linuxs() {
    let of = |body: PacketBody| Packet { lci: Lci::ZERO, body }.encode()[2];
    assert_eq!(of(PacketBody::CallAccepted), 0x0F);
    assert_eq!(
        of(PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 }),
        0x1B
    );
    assert_eq!(of(PacketBody::ResetConfirmation), 0x1F);
    assert_eq!(of(PacketBody::RestartConfirmation), 0xFF);
    assert_eq!(of(PacketBody::Diagnostic { code: 0, explanation: Bytes::new() }), 0xF1);
    // CALL ACCEPTED is sent with the empty address and facility lengths
    // that Linux writes, and parses without them too.
    let accepted = Packet { lci: Lci::ZERO, body: PacketBody::CallAccepted };
    assert_eq!(accepted.encode(), vec![0x10, 0x00, 0x0F, 0x00, 0x00]);
    assert_eq!(Packet::parse(&[0x10, 0x00, 0x0F]), Ok(accepted));
}

#[test]
fn restart_and_reject_roundtrip() {
    for pkt in [
        Packet {
            lci: Lci::ZERO,
            body: PacketBody::RestartRequest {
                cause: RestartCause::NetworkOperational,
                diagnostic: 0,
            },
        },
        Packet { lci: Lci::ZERO, body: PacketBody::RestartConfirmation },
        Packet { lci: Lci::try_from(7).unwrap(), body: PacketBody::Rej { nr: seq(6) } },
    ] {
        let encoded = pkt.encode();
        assert_eq!(Packet::parse(&encoded), Ok(pkt));
    }
    assert_eq!(
        Packet {
            lci: Lci::ZERO,
            body: PacketBody::RestartRequest {
                cause: RestartCause::NetworkOperational,
                diagnostic: 0
            }
        }
        .encode(),
        vec![0x10, 0x00, 0xFB, 0x07, 0x00]
    );
    assert_eq!(
        Packet { lci: Lci::try_from(7).unwrap(), body: PacketBody::Rej { nr: seq(6) } }.encode(),
        vec![0x10, 0x07, 0xC9]
    );
}

#[test]
fn parse_call_request() {
    // GFI=0x10, LCI=1, type=0x0B, addr_len=0xAA,
    // dest=2080931214, src=2080123456
    let mut data = vec![0x10, 0x01, CALL_REQUEST, 0xAA];
    data.extend_from_slice(&[0x20, 0x80, 0x93, 0x12, 0x14]); // dest
    data.extend_from_slice(&[0x20, 0x80, 0x12, 0x34, 0x56]); // src

    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(pkt.lci, Lci::try_from(1).unwrap());
    match &pkt.body {
        PacketBody::CallRequest { dest, src, .. } => {
            assert_eq!(dest.hyphenated(), "2080-931214");
            assert_eq!(src.hyphenated(), "2080-123456");
        }
        other => panic!("expected CallRequest, got {other:?}"),
    }
}

#[test]
fn parse_call_accepted() {
    let data = [0x10, 0x01, CALL_ACCEPTED];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(pkt.body, PacketBody::CallAccepted);
}

#[test]
fn parse_clear_request() {
    let data = [0x10, 0x01, CLEAR_REQUEST, 0x05, 0x42];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(
        pkt.body,
        PacketBody::ClearRequest {
            cause: Cause::NetworkCongestion,
            diagnostic: 0x42,
            facilities: Bytes::new(),
        }
    );
}

#[test]
fn parse_clear_confirmation() {
    let data = [0x10, 0x01, CLEAR_CONFIRMATION];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(pkt.body, PacketBody::ClearConfirmation);
}

#[test]
fn parse_data() {
    // N(R)=3, N(S)=2, no M bit: type = (3<<5) | (2<<1) | 0 = 0x64
    let data = [0x10, 0x01, 0x64, b'H', b'i'];
    let pkt = Packet::parse(&data).unwrap();
    match &pkt.body {
        PacketBody::Data { ns, nr, q, more, data } => {
            assert_eq!(*ns, seq(2));
            assert_eq!(*nr, seq(3));
            assert!(!q);
            assert!(!more);
            assert_eq!(&data[..], b"Hi");
        }
        other => panic!("expected Data, got {other:?}"),
    }
}

#[test]
fn parse_data_with_q_and_m() {
    // Q bit in GFI (0x90), M bit in type byte (0x10).
    // N(R)=1, N(S)=0, M=1: type = (1<<5) | (0<<1) | 0x10 = 0x30
    let data = [0x90, 0x01, 0x30, b'X'];
    let pkt = Packet::parse(&data).unwrap();
    match &pkt.body {
        PacketBody::Data { ns, nr, q, more, .. } => {
            assert_eq!(*ns, seq(0));
            assert_eq!(*nr, seq(1));
            assert!(q);
            assert!(more);
        }
        other => panic!("expected Data, got {other:?}"),
    }
}

#[test]
fn parse_rr() {
    // N(R)=5: type = (5<<5) | 0x01 = 0xA1
    let data = [0x10, 0x01, 0xA1];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(pkt.body, PacketBody::Rr { nr: seq(5) });
}

#[test]
fn parse_rnr() {
    // N(R)=7: type = (7<<5) | 0x05 = 0xE5
    let data = [0x10, 0x01, 0xE5];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(pkt.body, PacketBody::Rnr { nr: seq(7) });
}

#[test]
fn parse_reset_request() {
    let data = [0x10, 0x01, RESET_REQUEST, 0x00, 0x00];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(
        pkt.body,
        PacketBody::ResetRequest { cause: ResetCause::DteOriginated, diagnostic: 0 }
    );
}

#[test]
fn parse_diagnostic() {
    let data = [0x10, 0x00, DIAGNOSTIC, 0x38];
    let pkt = Packet::parse(&data).unwrap();
    assert_eq!(pkt.lci, Lci::ZERO);
    assert_eq!(pkt.body, PacketBody::Diagnostic { code: 0x38, explanation: Bytes::new() });
}

#[test]
fn too_short() {
    assert_eq!(parsed(&[0x10, 0x01]), Err(Error::TooShort));
}

#[test]
fn bad_gfi() {
    assert_eq!(parsed(&[0x30, 0x01, 0x0B]), Err(Error::BadGfi(0x30)));
}

#[test]
fn call_request_truncated() {
    let data = [0x10, 0x01, CALL_REQUEST, 0xAA, 0x20];
    assert_eq!(parsed(&data), Err(Error::CallRequestTruncated));
}

#[test]
fn encode_roundtrip_call_request() {
    let pkt = Packet {
        lci: Lci::try_from(42).unwrap(),
        body: PacketBody::CallRequest {
            dest: "2080-931214".parse::<Address>().unwrap(),
            src: "2080-123456".parse::<Address>().unwrap(),
            facilities: Bytes::from_static(&[0x00]),
        },
    };
    let encoded = pkt.encode();
    let parsed = Packet::parse(&encoded).unwrap();
    assert_eq!(parsed, pkt);
}

#[test]
fn encode_roundtrip_data() {
    let pkt = Packet {
        lci: Lci::try_from(1).unwrap(),
        body: PacketBody::Data {
            ns: seq(3),
            nr: seq(5),
            q: false,
            more: false,
            data: Bytes::from_static(b"hello"),
        },
    };
    let encoded = pkt.encode();
    let parsed = Packet::parse(&encoded).unwrap();
    assert_eq!(parsed, pkt);
}

#[test]
fn encode_roundtrip_clear() {
    let pkt = Packet {
        lci: Lci::try_from(100).unwrap(),
        body: PacketBody::ClearRequest {
            cause: Cause::NotObtainable,
            diagnostic: 0xFF,
            facilities: Bytes::new(),
        },
    };
    let encoded = pkt.encode();
    let parsed = Packet::parse(&encoded).unwrap();
    assert_eq!(parsed, pkt);
}

#[test]
fn a_clear_says_where_the_call_failed_and_a_plain_one_stays_five_bytes() {
    // A node refusing a call says where it failed, in the clear's
    // facility field after an address-lengths byte.  A reader that wants
    // only the cause reads the first five bytes and ignores the rest,
    // which is what Linux does with a clear.
    let failed = crate::rose::codec::facility::Failed {
        call: id("VK2XYZ"),
        address: "2080999999".parse::<Address>().unwrap(),
    };
    let pkt = Packet {
        lci: Lci::try_from(100).unwrap(),
        body: PacketBody::ClearRequest {
            cause: Cause::NotObtainable,
            diagnostic: 0,
            facilities: Bytes::from(failed.encode()),
        },
    };
    let encoded = pkt.encode();
    assert_eq!(&encoded[..5], &[0x10, 0x64, CLEAR_REQUEST, 0x0D, 0x00]);
    assert_eq!(encoded[5], 0x00, "no addresses");
    assert_eq!(Packet::parse(&encoded), Ok(pkt));

    // A plain clear has no address-lengths byte and no facility field.
    let plain = Packet {
        lci: Lci::try_from(100).unwrap(),
        body: PacketBody::ClearRequest {
            cause: Cause::NotObtainable,
            diagnostic: 0,
            facilities: Bytes::new(),
        },
    };
    assert_eq!(plain.encode().len(), 5);
}

#[test]
fn encode_roundtrip_rr() {
    let pkt = Packet { lci: Lci::try_from(7).unwrap(), body: PacketBody::Rr { nr: seq(6) } };
    let encoded = pkt.encode();
    let parsed = Packet::parse(&encoded).unwrap();
    assert_eq!(parsed, pkt);
}

#[test]
fn lci_high_bits_in_header() {
    // LCI = 0x1FF (high nibble = 1, low byte = 0xFF)
    let pkt = Packet { lci: Lci::try_from(0x1FF).unwrap(), body: PacketBody::ClearConfirmation };
    let encoded = pkt.encode();
    assert_eq!(encoded[0], 0x11, "GFI 0x10 with the LCI high nibble");
    assert_eq!(encoded[1], 0xFF); // low byte
    let parsed = Packet::parse(&encoded).unwrap();
    assert_eq!(parsed.lci.value(), 0x1FF);
}

#[test]
fn cause_roundtrip() {
    let causes = [
        Cause::DteOriginated,
        Cause::NumberBusy,
        Cause::InvalidFacility,
        Cause::NetworkCongestion,
        Cause::OutOfOrder,
        Cause::AccessBarred,
        Cause::NotObtainable,
        Cause::RemoteProcedure,
        Cause::LocalProcedure,
        Cause::ShipAbsent,
        Cause::Other(0x42),
    ];
    for cause in causes {
        assert_eq!(Cause::from(cause.to_byte()), cause);
    }
}

#[test]
fn a_call_request_is_truncated_at_thirteen_bytes_and_whole_at_fourteen() {
    let mut call = vec![0x10, 0x01, CALL_REQUEST, 0xAA];
    call.extend([0x20, 0x80, 0x93, 0x12, 0x14, 0x20, 0x80, 0x12, 0x34, 0x56]);
    assert_eq!(parsed(&call[..13]), Err(Error::CallRequestTruncated));
    assert_eq!(
        Packet::parse(&call),
        Ok(Packet {
            lci: Lci::try_from(1).unwrap(),
            body: PacketBody::CallRequest {
                dest: "2080-931214".parse::<Address>().unwrap(),
                src: "2080-123456".parse::<Address>().unwrap(),
                facilities: Bytes::new(),
            },
        })
    );
    // A short packet is refused before its address-lengths byte is
    // checked.
    call[3] = 0xBB;
    assert_eq!(parsed(&call[..13]), Err(Error::CallRequestTruncated));
}

/// A channel displays as its number, and debugs with its type name.
#[test]
fn an_lci_displays_as_its_number() {
    let lci = Lci::try_from(0x5A3).unwrap();
    assert_eq!(format!("{lci}"), "1443");
    assert_eq!(format!("{lci:?}"), "Lci(1443)");
}

/// A cause displays as its X.25 name, or as its code if it has none.
#[test]
fn a_cause_reads_as_x25_names_it() {
    assert_eq!(Cause::NotObtainable.to_string(), "not obtainable");
    assert_eq!(Cause::NumberBusy.to_string(), "number busy");
    assert_eq!(Cause::ShipAbsent.to_string(), "ship absent");
    assert_eq!(Cause::Other(0x07).to_string(), "cause 0x07");
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(<Error as ParserError<Input<'_>>>::into_inner(Error::TooShort), Ok(Error::TooShort));
}

fn interrupt_data(octets: &[u8]) -> InterruptData {
    InterruptData::new(Bytes::copy_from_slice(octets)).expect("one to thirty-two octets")
}

#[test]
fn an_interrupt_parses_and_encodes_with_its_user_data() {
    let interrupt = Packet {
        lci: Lci::try_from(0x123).unwrap(),
        body: PacketBody::Interrupt { data: interrupt_data(&[0xAB, 0xCD]) },
    };
    assert_eq!(interrupt.encode(), vec![0x11, 0x23, 0x23, 0xAB, 0xCD]);
    assert_eq!(Packet::parse(&[0x11, 0x23, 0x23, 0xAB, 0xCD]), Ok(interrupt));
}

#[test]
fn an_interrupt_confirmation_parses_and_encodes_as_its_type_alone() {
    let confirmation =
        Packet { lci: Lci::try_from(9).unwrap(), body: PacketBody::InterruptConfirmation };
    assert_eq!(confirmation.encode(), vec![0x10, 0x09, 0x27]);
    assert_eq!(Packet::parse(&[0x10, 0x09, 0x27]), Ok(confirmation));
}

#[test]
fn interrupt_user_data_is_one_to_thirty_two_octets() {
    assert_eq!(InterruptData::new(Bytes::new()), None);
    assert_eq!(interrupt_data(&[0x01]).as_bytes(), &[0x01]);
    assert_eq!(interrupt_data(&[0x5A; 32]).as_bytes(), &[0x5A; 32]);
    assert_eq!(InterruptData::new(Bytes::from_static(&[0x5A; 33])), None);
    assert_eq!(Bytes::from(interrupt_data(&[0x07, 0x08])), Bytes::from_static(&[0x07, 0x08]));
}

#[test]
fn an_interrupt_with_no_user_data_or_more_than_thirty_two_octets_is_refused() {
    assert_eq!(parsed(&[0x10, 0x01, 0x23]), Err(Error::InterruptLength(0)));
    let long = [&[0x10, 0x01, 0x23][..], &[0x5A; 33]].concat();
    assert_eq!(parsed(&long), Err(Error::InterruptLength(33)));
}

#[test]
fn a_packet_that_cannot_be_taken_is_refused_with_its_first_three_octets() {
    let unknown = Packet::parse(&[0x10, 0x01, 0x07, 0x55]).unwrap_err();
    assert_eq!(unknown.header, Bytes::from_static(&[0x10, 0x01, 0x07]));
    assert_eq!(unknown.error, Error::UnknownType(0x07));
    assert_eq!(unknown.lci(), Some(Lci::try_from(1).unwrap()));

    let typeless = Packet::parse(&[0x12, 0x34]).unwrap_err();
    assert_eq!(typeless.header, Bytes::from_static(&[0x12, 0x34]));
    assert_eq!(typeless.error, Error::TooShort);
    assert_eq!(typeless.lci(), Some(Lci::try_from(0x234).unwrap()));

    let one = Packet::parse(&[0x10]).unwrap_err();
    assert_eq!(one.header, Bytes::from_static(&[0x10]));
    assert_eq!(one.error, Error::TooShort);
    assert_eq!(one.lci(), None);

    let gfi = Packet::parse(&[0x30, 0x01]).unwrap_err();
    assert_eq!(gfi.header, Bytes::from_static(&[0x30, 0x01]));
    assert_eq!(gfi.error, Error::BadGfi(0x30));
}

#[test]
fn a_diagnostic_packet_carries_its_explanation() {
    let explanation = Bytes::from_static(&[0x10, 0x01, 0x07]);
    let diagnostic =
        Packet { lci: Lci::ZERO, body: PacketBody::Diagnostic { code: 0x21, explanation } };
    assert_eq!(diagnostic.encode(), vec![0x10, 0x00, 0xF1, 0x21, 0x10, 0x01, 0x07]);
    assert_eq!(Packet::parse(&[0x10, 0x00, 0xF1, 0x21, 0x10, 0x01, 0x07]), Ok(diagnostic));
}

#[test]
fn a_reset_cause_reads_as_x25s_table_of_resetting_causes_names_it() {
    assert_eq!(ResetCause::DteOriginated.to_string(), "DTE originated");
    assert_eq!(ResetCause::from(0x01).to_string(), "out of order");
    assert_eq!(ResetCause::from(0x03).to_string(), "remote procedure error");
    assert_eq!(ResetCause::from(0x05).to_string(), "local procedure error");
    assert_eq!(ResetCause::from(0x07).to_string(), "network congestion");
    assert_eq!(ResetCause::from(0x09).to_string(), "remote DTE operational");
    assert_eq!(ResetCause::from(0x0F).to_string(), "network operational");
    assert_eq!(ResetCause::from(0x11).to_string(), "incompatible destination");
    assert_eq!(ResetCause::from(0x1D).to_string(), "network out of order");
    assert_eq!(ResetCause::from(0x13).to_string(), "cause 0x13");
}

#[test]
fn a_restart_cause_reads_as_x25s_table_of_restarting_causes_names_it() {
    assert_eq!(RestartCause::DteOriginated.to_string(), "DTE originated");
    assert_eq!(RestartCause::from(0x01).to_string(), "local procedure error");
    assert_eq!(RestartCause::from(0x03).to_string(), "network congestion");
    assert_eq!(RestartCause::from(0x07).to_string(), "network operational");
    assert_eq!(RestartCause::from(0x05).to_string(), "cause 0x05");
}

#[test]
fn a_reset_and_a_restart_read_their_causes_from_their_own_tables() {
    let reset = Packet::parse(&[0x10, 0x01, 0x1B, 0x05, 0x21]).unwrap();
    let local = ResetCause::LocalProcedure;
    assert_eq!(reset.body, PacketBody::ResetRequest { cause: local, diagnostic: 0x21 });
    let restart = Packet::parse(&[0x10, 0x00, 0xFB, 0x01, 0x00]).unwrap();
    let local = RestartCause::LocalProcedure;
    assert_eq!(restart.body, PacketBody::RestartRequest { cause: local, diagnostic: 0 });
    assert_eq!(u8::from(ResetCause::IncompatibleDestination), 0x11);
    assert_eq!(u8::from(RestartCause::NetworkCongestion), 0x03);
}

fn kind_of(octets: &'static [u8]) -> Option<Kind> {
    Unread::parse(Bytes::from_static(octets)).map(|packet| packet.kind)
}

#[test]
fn an_unread_packet_says_its_channel_of_twelve_bits_whatever_its_format() {
    let packet = Unread::parse(Bytes::from_static(&[0xEA, 0xBC, 0x07])).unwrap();
    assert_eq!(packet.lci, Lci::try_from(0xABC).unwrap());
    assert_eq!(packet.kind, Kind::Other(0x07));
}

#[test]
fn an_unread_packet_is_told_apart_by_its_type_octet() {
    assert_eq!(kind_of(&[0x10, 0x01, 0x0B]), Some(Kind::CallRequest));
    assert_eq!(kind_of(&[0x10, 0x01, 0x0F, 0x00, 0x00]), Some(Kind::CallAccepted));
    assert_eq!(kind_of(&[0x10, 0x01, 0x17]), Some(Kind::ClearConfirmation));
    assert_eq!(kind_of(&[0x10, 0x01, 0x1B, 0x05, 0x01]), Some(Kind::ResetRequest));
    assert_eq!(kind_of(&[0x10, 0x01, 0x1F]), Some(Kind::ResetConfirmation));
    assert_eq!(kind_of(&[0x10, 0x01, 0x23, 0x41]), Some(Kind::Interrupt));
    assert_eq!(kind_of(&[0x10, 0x01, 0x27]), Some(Kind::InterruptConfirmation));
    assert_eq!(kind_of(&[0x10, 0x01, 0x61]), Some(Kind::FlowControl));
    assert_eq!(kind_of(&[0x10, 0x01, 0x65]), Some(Kind::FlowControl));
    assert_eq!(kind_of(&[0x10, 0x01, 0x69]), Some(Kind::FlowControl));
    assert_eq!(kind_of(&[0x10, 0x01, 0xFB]), Some(Kind::Other(0xFB)));
}

#[test]
fn an_unread_clear_request_says_its_cause_and_zero_when_it_has_none() {
    let out_of_order = Kind::ClearRequest { cause: Cause::OutOfOrder };
    assert_eq!(kind_of(&[0x10, 0x01, 0x13, 0x09, 0x05]), Some(out_of_order));
    let none = Kind::ClearRequest { cause: Cause::DteOriginated };
    assert_eq!(kind_of(&[0x10, 0x01, 0x13]), Some(none));
}

#[test]
fn an_unread_data_packet_says_how_much_user_data_it_carries() {
    assert_eq!(kind_of(&[0x10, 0x01, 0x00]), Some(Kind::Data { length: 0 }));
    assert_eq!(kind_of(&[0x50, 0x01, 0xD6, 0x41, 0x42]), Some(Kind::Data { length: 2 }));
    let modulo_128 = kind_of(&[0x20, 0x01, 0x02, 0x04, 0x41, 0x42]);
    assert_eq!(modulo_128, Some(Kind::Data { length: 2 }));
}

#[test]
fn a_packet_too_short_to_carry_a_type_is_not_an_unread_packet() {
    assert_eq!(kind_of(&[]), None);
    assert_eq!(kind_of(&[0x10]), None);
    assert_eq!(kind_of(&[0x10, 0x01]), None);
}

#[test]
fn an_unread_packet_goes_out_on_another_channel_with_its_other_octets_as_they_came() {
    let packet = Unread::parse(Bytes::from_static(&[0xD1, 0x23, 0x13, 0x0D, 0x05, 0xAA])).unwrap();
    let out = packet.on(Lci::try_from(0xABC).unwrap());
    assert_eq!(out, Bytes::from_static(&[0xDA, 0xBC, 0x13, 0x0D, 0x05, 0xAA]));
}

#[test]
fn an_unread_clear_request_given_another_cause_keeps_its_other_octets() {
    let packet = Unread::parse(Bytes::from_static(&[0x10, 0x01, 0x13, 0x0D, 0x05, 0xAA])).unwrap();
    let out = packet.with_cause(Cause::OutOfOrder).on(Lci::try_from(7).unwrap());
    assert_eq!(out, Bytes::from_static(&[0x10, 0x07, 0x13, 0x09, 0x05, 0xAA]));
}
