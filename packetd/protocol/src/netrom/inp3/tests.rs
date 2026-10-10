// SPDX-License-Identifier: ISC

use super::*;

fn id(s: &str) -> station::Id {
    station::Id::try_from(s).unwrap()
}

fn alias(s: &str) -> Alias {
    Alias::new(s).unwrap()
}

// --- target time ---

#[test]
fn a_target_time_stops_at_the_horizon_and_says_so() {
    assert_eq!(TargetTime::new(150).ticks(), 150);
    assert_eq!(TargetTime::new(150).to_string(), "1.50s");
    assert_eq!(TargetTime::new(60_001), TargetTime::HORIZON);
    assert!(TargetTime::HORIZON.is_negative());
    assert!(!TargetTime::new(59_999).is_negative());
    assert_eq!(TargetTime::HORIZON.to_string(), "unreachable");
    assert_eq!(
        TargetTime::from_duration(Duration::from_millis(1234)).ticks(),
        123
    );
    assert_eq!(
        TargetTime::from_duration(Duration::from_secs(700)),
        TargetTime::HORIZON
    );
    assert_eq!(TargetTime::new(59_990).plus(20), TargetTime::HORIZON);
    assert_eq!(TargetTime::new(100).plus(7).ticks(), 107);
}

// --- RIF ---

/// BuildRIF: N7LEM, 1 hop, 150 (1.5 s), alias TEST.
fn linbpq_rip_bytes() -> Vec<u8> {
    let mut bytes = vec![0xFF];
    bytes.extend_from_slice(&NodeAddress::from(id("N7LEM")).encode());
    bytes.push(1);
    bytes.extend_from_slice(&[0x00, 0x96]);
    bytes.extend_from_slice(&[6, 0x00]);
    bytes.extend_from_slice(b"TEST");
    bytes.push(0x00);
    bytes
}

#[test]
fn a_rif_is_what_linbpq_builds_and_parses() {
    let rif = Rif {
        rips: vec![Rip {
            node: id("N7LEM"),
            hops: 1,
            time: TargetTime::new(150),
            options: vec![RipOption::Alias(alias("TEST"))],
        }],
    };
    assert_eq!(rif.encode(), linbpq_rip_bytes());
    assert_eq!(rif.encode().len(), 18);
    assert_eq!(Rif::parse(&linbpq_rip_bytes()).unwrap(), rif);
    assert_eq!(rif.rips[0].encoded_len(), 17);
    assert_eq!(rif.rips[0].alias(), Some(alias("TEST")));

    // No options: eleven bytes, EOP right after the time.
    let bare = Rif {
        rips: vec![Rip {
            node: id("W1AW"),
            hops: 3,
            time: TargetTime::HORIZON,
            options: vec![],
        }],
    };
    let bytes = bare.encode();
    assert_eq!(bytes.len(), 1 + 11);
    assert_eq!(&bytes[8..12], &[3, 0xEA, 0x60, 0x00]);
    assert_eq!(Rif::parse(&bytes).unwrap(), bare);
    assert_eq!(bare.rips[0].alias(), None);
}

#[test]
fn options_roundtrip_and_an_unknown_one_is_kept_as_received() {
    let rif = Rif {
        rips: vec![Rip {
            node: id("N7LEM"),
            hops: 2,
            time: TargetTime::new(300),
            options: vec![
                RipOption::Alias(alias("NODEA")),
                RipOption::Ip {
                    address: [44, 1, 2, 3],
                    mask: 24,
                },
                RipOption::Other {
                    kind: 0x10,
                    data: vec![1, 2, 3, 4, 5, 6, 7, 8],
                },
            ],
        }],
    };
    let bytes = rif.encode();
    // 1 + 10 + (2+5) + (2+5) + (2+8) + 1
    assert_eq!(bytes.len(), 36);
    assert_eq!(&bytes[11..18], &[7, 0x00, b'N', b'O', b'D', b'E', b'A']);
    assert_eq!(&bytes[18..25], &[7, 0x01, 44, 1, 2, 3, 24]);
    assert_eq!(&bytes[25..27], &[10, 0x10]);
    assert_eq!(Rif::parse(&bytes).unwrap(), rif);
    // An alias too long for one is kept as it came.
    let mut long = vec![0xFF];
    long.extend_from_slice(&NodeAddress::from(id("N7LEM")).encode());
    long.extend_from_slice(&[1, 0, 10, 9, 0x00]);
    long.extend_from_slice(b"TOOLONG");
    long.push(0);
    let parsed = Rif::parse(&long).unwrap();
    assert_eq!(
        parsed.rips[0].options,
        vec![RipOption::Other {
            kind: 0,
            data: b"TOOLONG".to_vec()
        }]
    );
    assert_eq!(parsed.encode(), long);
}

#[test]
fn a_rif_that_is_not_one_says_why() {
    assert_eq!(Rif::parse(&[]), Err(Error::Truncated(0)));
    assert_eq!(Rif::parse(&[0x00]), Err(Error::NotRif(0)));
    assert_eq!(Rif::parse(&[0xFF, 1, 2, 3]), Err(Error::Truncated(1)));
    let mut bad_call = vec![0xFF];
    bad_call.extend_from_slice(&[0x01; 7]);
    bad_call.extend_from_slice(&[1, 0, 10, 0]);
    assert_eq!(Rif::parse(&bad_call), Err(Error::Callsign(1)));
    let mut bad_option = linbpq_rip_bytes();
    bad_option[11] = 1;
    assert_eq!(Rif::parse(&bad_option), Err(Error::Option(11)));
    let mut past_end = linbpq_rip_bytes();
    past_end[11] = 40;
    assert_eq!(Rif::parse(&past_end), Err(Error::Option(11)));
    let mut no_eop = linbpq_rip_bytes();
    no_eop.pop();
    assert_eq!(Rif::parse(&no_eop), Err(Error::Truncated(17)));
    assert_eq!(
        Rif::parse(&[0xFF]).unwrap(),
        Rif::default(),
        "empty is a RIF"
    );
}

#[test]
fn rips_are_framed_whole_within_paclen() {
    let rip = |n: usize| Rip {
        node: id(&format!("K{n}AA")),
        hops: 1,
        time: TargetTime::new(100),
        options: vec![RipOption::Alias(alias("NODE"))],
    };
    // Each is 17 bytes; four fit in 70 with the signature (1 + 68).
    let frames = Rif::framed((1..=9).map(rip), 70);
    assert_eq!(
        frames.iter().map(|f| f.rips.len()).collect::<Vec<_>>(),
        vec![4, 4, 1]
    );
    assert!(frames.iter().all(|f| f.encode().len() <= 70));
    // One too big for any frame is left out.
    let frames = Rif::framed(vec![rip(1), rip(2)], 17);
    assert!(frames.is_empty());
    assert!(Rif::framed(vec![], 236).is_empty());
}

// --- RTT message ---

#[test]
fn an_rtt_message_is_linbpqs_236_bytes() {
    let message = RttMessage {
        sent: 12345,
        srtt: 17,
        last: 20,
        id: 3,
        alias: alias("NODEA"),
        software: *b"UKZA0001 ",
        flags: Flags {
            inp: true,
            max_rtt: Some(90),
            max_hops: Some(4),
            ip: None,
        },
    };
    let bytes = message.encode();
    assert_eq!(bytes.len(), RTT_LEN);
    let mut expected = b"L3RTT:      12345         17         20          3 NODEA  LEVEL3_V2.1 UKZA0001 $M90 $N $H4".to_vec();
    expected.resize(RTT_LEN, b' ');
    assert_eq!(bytes.to_vec(), expected);
    assert_eq!(RttMessage::parse(&bytes).unwrap(), message);
}

#[test]
fn an_rtt_message_from_a_left_aligned_sender_is_read_too() {
    let mut text = format!(
        "L3RTT: {:<10} {:<10} {:<10} {:<10} {:<7}{}{}{}",
        100, 50, 40, 7, "RAZOR", "LEVEL3_V2.1 ", "BPQ32004 ", "$M90 $N $H4 $I4"
    )
    .into_bytes();
    text.resize(RTT_LEN, b' ');
    let message = RttMessage::parse(&text).unwrap();
    assert_eq!(
        (message.sent, message.srtt, message.last, message.id),
        (100, 50, 40, 7)
    );
    assert_eq!(message.alias, alias("RAZOR"));
    assert_eq!(&message.software, b"BPQ32004 ");
    assert_eq!(
        message.flags,
        Flags {
            inp: true,
            max_rtt: Some(90),
            max_hops: Some(4),
            ip: Some("4".into()),
        }
    );
    assert_eq!(RttMessage::parse(b"L3RTT: garbage"), Err(Error::NotRtt));
    let mut wrong_space = text.clone();
    wrong_space[17] = b'x';
    assert_eq!(RttMessage::parse(&wrong_space), Err(Error::NotRtt));
    assert_eq!(l3rtt(), id("L3RTT"));
}

// --- the probe ---

fn params() -> ProbeParams {
    ProbeParams {
        interval: Duration::from_secs(60),
        timeout: Duration::from_secs(6),
        retries: 2,
        max_rtt: Duration::from_secs(60),
        alias: alias("NJ7P"),
        software: *b"UKZA0001 ",
        flags: Flags {
            inp: true,
            max_rtt: Some(90),
            max_hops: Some(4),
            ip: None,
        },
    }
}

fn sent(actions: &[Action]) -> RttMessage {
    match actions {
        [Action::Send(m)] => m.clone(),
        other => panic!("expected one Send, got {other:?}"),
    }
}

#[test]
fn the_first_reflection_establishes_the_interlink_and_measures_it() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    assert_eq!(probe.phase(), Phase::Establishing);
    assert_eq!(probe.next_deadline(), t0);
    let first = sent(&probe.tick(t0));
    assert_eq!((first.sent, first.id, first.srtt), (0, 1, 0));
    assert_eq!(first.alias, alias("NJ7P"));
    assert_eq!(probe.tick(t0 + Duration::from_secs(1)), vec![], "waiting");
    assert_eq!(probe.next_deadline(), t0 + Duration::from_secs(6));

    // Reflected 300 ms later: RTT 30, SRTT 30, transport time 15.
    let back = probe.reflected(t0 + Duration::from_millis(300), &first);
    assert_eq!(back, Some(Measured::Established));
    assert_eq!(probe.phase(), Phase::Established);
    assert_eq!(probe.srtt(), Some(30));
    assert_eq!(probe.transport_time(), 15);
    assert_eq!(probe.next_deadline(), t0 + Duration::from_secs(60));

    // The next goes at the interval, with what was measured.
    assert_eq!(probe.tick(t0 + Duration::from_secs(59)), vec![]);
    let second = sent(&probe.tick(t0 + Duration::from_secs(60)));
    assert_eq!(
        (second.sent, second.id, second.srtt, second.last),
        (6000, 2, 30, 30)
    );
    // A reflection of the wrong message is not ours.
    assert_eq!(probe.reflected(t0 + Duration::from_secs(61), &first), None);
    // 500 ms: SRTT (30*80 + 50*20)/100 = 34, transport 17: no change worth telling.
    assert_eq!(
        probe.reflected(t0 + Duration::from_millis(60_500), &second),
        Some(Measured::Same)
    );
    assert_eq!(probe.srtt(), Some(34));
}

#[test]
fn a_big_change_in_transport_time_is_told_once() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    let m = sent(&probe.tick(t0));
    probe.reflected(t0 + Duration::from_millis(200), &m);
    assert_eq!(probe.transport_time(), 10);
    let mut at = t0;
    let mut changes = Vec::new();
    for _ in 0..8 {
        at += Duration::from_secs(60);
        let m = sent(&probe.tick(at));
        // Reflected 5 s later each time: SRTT climbs toward 500.
        changes.push(probe.reflected(at + Duration::from_secs(5), &m));
    }
    assert!(matches!(changes[0], Some(Measured::Changed(c)) if c > 10));
    assert!(
        changes
            .iter()
            .filter(|c| matches!(c, Some(Measured::Changed(_))))
            .count()
            >= 2
    );
    assert!(probe.transport_time() > 100);
}

#[test]
fn unanswered_messages_are_sent_again_and_then_the_neighbor_is_lost() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    let m1 = sent(&probe.tick(t0));
    assert_eq!(m1.id, 1);
    let m2 = sent(&probe.tick(t0 + Duration::from_secs(6)));
    assert_eq!(m2.id, 2, "sent again");
    let m3 = sent(&probe.tick(t0 + Duration::from_secs(12)));
    assert_eq!(m3.id, 3);
    assert_eq!(probe.tick(t0 + Duration::from_secs(18)), vec![Action::Lost]);
    assert_eq!(probe.phase(), Phase::Lost);
    assert_eq!(probe.transport_time(), 0);
    assert_eq!(probe.next_deadline(), t0 + Duration::from_secs(78));
    // Measuring starts again after the interval; a reflection then
    // establishes the interlink anew.
    assert_eq!(probe.tick(t0 + Duration::from_secs(30)), vec![]);
    let m4 = sent(&probe.tick(t0 + Duration::from_secs(78)));
    assert_eq!(
        probe.reflected(t0 + Duration::from_millis(78_100), &m4),
        Some(Measured::Established)
    );
    assert_eq!(probe.phase(), Phase::Established);
}

#[test]
fn a_round_trip_too_long_to_believe_is_ignored() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    let m = sent(&probe.tick(t0));
    assert_eq!(probe.reflected(t0 + Duration::from_secs(61), &m), None);
    assert_eq!(probe.phase(), Phase::Establishing);
    assert_eq!(probe.srtt(), None);
}

#[test]
fn a_neighbors_message_says_what_it_is_and_is_reflected() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    let theirs = RttMessage {
        sent: 999,
        srtt: 45,
        last: 50,
        id: 9,
        alias: alias("RAZOR"),
        software: *b"BPQ32004 ",
        flags: Flags {
            inp: true,
            max_rtt: Some(90),
            max_hops: Some(4),
            ip: None,
        },
    };
    probe.request(&theirs);
    assert_eq!(probe.neighbor_srtt(), Some(45));
    assert_eq!(probe.neighbor().unwrap().alias, alias("RAZOR"));
    assert!(probe.neighbor().unwrap().flags.inp);
    // A smoothed round trip at the horizon is not believed.
    probe.request(&RttMessage {
        srtt: 60_000,
        ..theirs
    });
    assert_eq!(probe.neighbor_srtt(), Some(45));
    // Nothing of ours is affected.
    assert_eq!(probe.phase(), Phase::Establishing);
    assert_eq!(RTT_TTL, 2);
}

#[test]
fn an_ip_option_is_four_address_bytes_and_a_mask_and_any_other_length_is_kept_as_it_came() {
    assert_eq!(
        RipOption::of(0x01, &[44, 1, 2, 3, 24]),
        RipOption::Ip {
            address: [44, 1, 2, 3],
            mask: 24,
        }
    );
    assert_eq!(
        RipOption::of(0x01, &[44, 1, 2, 3]),
        RipOption::Other {
            kind: 0x01,
            data: vec![44, 1, 2, 3],
        }
    );
    assert_eq!(
        RipOption::of(0x01, &[44, 1, 2, 3, 24, 0]),
        RipOption::Other {
            kind: 0x01,
            data: vec![44, 1, 2, 3, 24, 0],
        }
    );
}

#[test]
fn a_rip_is_cut_short_at_nine_bytes_and_read_at_ten() {
    let mut rif = vec![0xFF];
    rif.extend_from_slice(&NodeAddress::from(id("N7LEM")).encode());
    rif.extend_from_slice(&[2, 0x01, 0x2C]);
    assert_eq!(Rif::parse(&rif[..10]), Err(Error::Truncated(1)));
    rif.push(0);
    assert_eq!(
        Rif::parse(&rif),
        Ok(Rif {
            rips: vec![Rip {
                node: id("N7LEM"),
                hops: 2,
                time: TargetTime::new(300),
                options: vec![],
            }],
        })
    );
}

#[test]
fn an_rtt_message_is_read_at_ninety_nine_bytes_and_not_at_ninety_eight() {
    let mut text = format!(
        "L3RTT: {:<10} {:<10} {:<10} {:<10} {:<7}{}{}{}",
        100, 50, 40, 7, "RAZOR", "LEVEL3_V2.1 ", "BPQ32004 ", "$M90 $N $H4 $I4"
    )
    .into_bytes();
    text.resize(99, b' ');
    let message = RttMessage::parse(&text).unwrap();
    assert_eq!(message.alias, alias("RAZOR"));
    assert_eq!(&message.software, b"BPQ32004 ");
    assert_eq!(RttMessage::parse(&text[..98]), Err(Error::NotRtt));
}

#[test]
fn a_lone_dollar_among_the_flags_is_no_flag() {
    let mut text = format!(
        "L3RTT: {:<10} {:<10} {:<10} {:<10} {:<7}{}{}{}",
        1, 2, 3, 4, "RAZOR", "LEVEL3_V2.1 ", "BPQ32004 ", "$ $N $"
    )
    .into_bytes();
    text.resize(RTT_LEN, b' ');
    assert_eq!(
        RttMessage::parse(&text).unwrap().flags,
        Flags {
            inp: true,
            ..Flags::default()
        }
    );
}

#[test]
fn ip_and_unknown_options_include_their_length_and_type_octets() {
    let mut rip = Rip {
        node: id("N7LEM"),
        hops: 1,
        time: TargetTime::new(150),
        options: vec![RipOption::Ip {
            address: [44, 1, 2, 3],
            mask: 24,
        }],
    };
    assert_eq!(rip.encoded_len(), 18);
    rip.options = vec![RipOption::Other {
        kind: 10,
        data: vec![1, 2, 3],
    }];
    assert_eq!(rip.encoded_len(), 16);
}

#[test]
fn rips_that_exactly_fill_paclen_stay_in_one_nonempty_frame() {
    let rip = Rip {
        node: id("N7LEM"),
        hops: 1,
        time: TargetTime::new(150),
        options: vec![],
    };
    assert_eq!(
        Rif::framed(vec![rip.clone()], 12),
        vec![Rif {
            rips: vec![rip.clone()]
        }]
    );
    assert_eq!(
        Rif::framed(vec![rip.clone(), rip.clone()], 23),
        vec![Rif {
            rips: vec![rip.clone(), rip]
        }]
    );
}

#[test]
fn a_round_trip_at_the_maximum_establishes_the_link() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    let message = sent(&probe.tick(t0));
    assert_eq!(
        probe.reflected(t0 + Duration::from_secs(60), &message),
        Some(Measured::Established)
    );
    assert_eq!(probe.phase(), Phase::Established);
    assert_eq!(probe.srtt(), Some(6000));
    assert_eq!(probe.transport_time(), 3000);
}

#[test]
fn a_transport_time_change_of_exactly_100_ms_is_not_announced() {
    let t0 = Instant::now();
    let mut probe = Probe::new(params(), t0);
    let first = sent(&probe.tick(t0));
    assert_eq!(
        probe.reflected(t0 + Duration::from_millis(200), &first),
        Some(Measured::Established)
    );
    assert_eq!(probe.srtt(), Some(20));
    assert_eq!(probe.transport_time(), 10);
    let second = sent(&probe.tick(t0 + Duration::from_secs(60)));
    assert_eq!(
        probe.reflected(t0 + Duration::from_millis(61_200), &second),
        Some(Measured::Same)
    );
    assert_eq!(probe.srtt(), Some(40));
    assert_eq!(probe.transport_time(), 20);
}

#[test]
fn the_alias_is_found_among_other_options() {
    let rip = Rip {
        node: id("N7LEM"),
        hops: 1,
        time: TargetTime::new(150),
        options: vec![
            RipOption::Ip {
                address: [44, 1, 2, 3],
                mask: 24,
            },
            RipOption::Alias(alias("TEST")),
        ],
    };
    assert_eq!(rip.alias(), Some(alias("TEST")));
}

#[test]
fn an_rtt_message_says_the_ip_versions_and_skips_a_flag_it_does_not_know() {
    let message = RttMessage {
        sent: 1,
        srtt: 2,
        last: 3,
        id: 4,
        alias: alias("NODEA"),
        software: *b"UKZA0001 ",
        flags: Flags {
            ip: Some("4".to_owned()),
            ..Flags::default()
        },
    };
    let bytes = message.encode();
    let mut expected =
        b"L3RTT:          1          2          3          4 NODEA  LEVEL3_V2.1 UKZA0001 $I4"
            .to_vec();
    expected.resize(RTT_LEN, b' ');
    assert_eq!(bytes.to_vec(), expected);

    let mut text = format!(
        "L3RTT: {:<10} {:<10} {:<10} {:<10} {:<7}{}{}{}",
        1, 2, 3, 4, "RAZOR", "LEVEL3_V2.1 ", "BPQ32004 ", "$X9 $H4"
    )
    .into_bytes();
    text.resize(RTT_LEN, b' ');
    assert_eq!(
        RttMessage::parse(&text).unwrap().flags,
        Flags {
            max_hops: Some(4),
            ..Flags::default()
        }
    );
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(
        <Error as ParserError<Input<'_>>>::into_inner(Error::NotRtt),
        Ok(Error::NotRtt)
    );
    assert_eq!(
        <NotRtt as ParserError<&[u8]>>::into_inner(NotRtt),
        Ok(NotRtt)
    );
}
