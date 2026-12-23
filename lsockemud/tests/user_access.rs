// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use bytes::Bytes;
use testkit::process::env_path;
use urf::packet::Received;
use urf::types::ax25::{Frame, Hop};
use urf::types::station;
use urf_protocol::ax25::{ControlField, Poll, PollFinal, UnnumberedKind};

mod support;
use support::{Caller, Heard, NEAR_X121, PATIENCE};

const XID_GROUP: [u8; 4] = [0x82, 0x80, 0x00, 0x1b];
const CLASSES_OF_PROCEDURES: [u8; 4] = [0x02, 0x02, 0x21, 0x00];
const HDLC_OPTIONAL_FUNCTIONS: [u8; 5] = [0x03, 0x03, 0x86, 0xa8, 0x22];
const I_FIELD_LENGTH_RECEIVE: [u8; 6] = [0x06, 0x04, 0x00, 0x00, 0x08, 0x00];
const WINDOW_SIZE_RECEIVE: [u8; 3] = [0x08, 0x01, 0x07];
const ACKNOWLEDGE_TIMER: [u8; 6] = [0x09, 0x04, 0x00, 0x00, 0x0b, 0xb8];
const RETRIES: [u8; 3] = [0x0a, 0x01, 0x0a];

const RSDWNLNK_ALARM: Duration = Duration::from_secs(60);
const LATE: Duration = Duration::from_secs(75);

fn id(callsign: &str) -> station::Id {
    station::Id::try_from(callsign).unwrap()
}

fn unrepeated(callsign: &str) -> Hop {
    Hop { id: id(callsign), repeated: false }
}

fn rsdwnlnk_for_every_rose_call(near: &support::Lsockemud) -> support::Ax25d {
    let rsdwnlnk = env_path("AX25TOOLS_PREFIX").join("sbin/rsdwnlnk");
    let conf = format!(
        "{{* VIA rose}}\ndefault * * * * * * - {} {} vhf KZ2X-9\n",
        support::user(),
        support::preloaded(near, &rsdwnlnk)
    );
    support::Ax25d::start(near, &conf)
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsdwnlnk_under_ax25d_calls_out_on_ax25_for_the_rose_caller_with_neither_digipeater_marked() {
    let near = support::Lsockemud::rose_without_association();
    let far = support::far_rose_node(&near);
    let ax25d = rsdwnlnk_for_every_rose_call(&near);
    near.lsockemud.says("every callsign at 3100123456 held at packetd", PATIENCE);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let heard = runtime.block_on(async {
        let mut heard = Heard::on_vhf(&far, "KZ2Y-5", "KZ2Y-8").await;
        let caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, "KZ2Y-8").await;
        let frame = heard.frame().await;
        drop(caller);
        frame
    });

    let parameters = [
        &XID_GROUP[..],
        &CLASSES_OF_PROCEDURES,
        &HDLC_OPTIONAL_FUNCTIONS,
        &I_FIELD_LENGTH_RECEIVE,
        &WINDOW_SIZE_RECEIVE,
        &ACKNOWLEDGE_TIMER,
        &RETRIES,
    ]
    .concat();
    let negotiation = Frame {
        src: id("KZ2Y-5"),
        dst: id("KZ2Y-8"),
        via: vec![unrepeated("765432"), unrepeated("KZ2X-9")],
        control: ControlField::U {
            kind: UnnumberedKind::Xid,
            poll_final: PollFinal::Poll(Poll::Poll),
        },
        pid: None,
        info: Bytes::from(parameters),
    };
    assert_eq!(heard, negotiation);
    let output = ax25d.stop();
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsdwnlnk_at_its_alarm_reports_einprogress_as_qualified_data_less_its_first_letter() {
    let near = support::Lsockemud::rose_without_association_calling_past_the_alarm();
    let far = support::far_rose_node(&near);
    let ax25d = rsdwnlnk_for_every_rose_call(&near);
    near.lsockemud.says("every callsign at 3100123456 held at packetd", PATIENCE);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (received, elapsed) = runtime.block_on(async {
        let mut caller = Caller::rose(&far, "KZ2Y-5", NEAR_X121, "N0NE-1").await;
        let called = Instant::now();
        let received = caller.received_within(LATE).await;
        (received, called.elapsed())
    });

    let report = "RROR: cannot connect to AX.25 callsign, Operation now in progress\r";
    assert_eq!(received, Received::Qualified(Bytes::from_static(report.as_bytes())));
    assert!((RSDWNLNK_ALARM..LATE).contains(&elapsed), "rsdwnlnk reported after {elapsed:?}");
    let output = ax25d.stop();
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
}
