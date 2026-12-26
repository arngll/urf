// SPDX-License-Identifier: ISC

//! FBB-style UI beacon formatting.
//!
//! Produces two kinds of AX.25 UI frame payloads for periodic broadcast:
//!
//! - **Header beacons** (destination `FBB`): Summaries of recent messages,
//!   one per line, terminated by a sentinel line containing `!!`.
//! - **Mail-for beacons** (destination `MAIL`): Lists callsigns that have
//!   unread personal mail waiting.

use std::fmt::Write as _;
use std::sync::Arc;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use messagesd_client::message as message_store;
use urf::station;
use urf_config::MailBeaconConfig;
use urf_mail::message;

use super::beacon::{Ui, send};

/// Format a header beacon payload from recent message headers.
///
/// Each message is formatted as:
/// ```text
/// <id> <type> <length> <to>    @<at>    <from>   <yymmdd> <subject>
/// ```
///
/// The beacon ends with a sentinel line:
/// ```text
/// <last_id> !!
/// ```
pub(crate) fn format_header_beacon(headers: &[message::Header]) -> Vec<u8> {
    let mut out = String::new();

    for hdr in headers {
        let ts = urf::time::utc(hdr.created, "%y%m%d");

        let _ = write!(
            out,
            "{:<6} {} {:>6} {:<6}{:<7} {:<6} {} {}\r",
            hdr.id.0,
            hdr.msg_type.as_char(),
            hdr.body_length,
            hdr.dst.columns().to,
            at_bbs(&hdr.dst),
            hdr.from,
            ts,
            hdr.subject,
        );
    }

    // Sentinel line
    let last_id = headers.last().map_or(0, |h| h.id.0);
    let _ = write!(out, "{last_id:<6} !!\r");

    out.into_bytes()
}

fn at_bbs(dst: &message::Destination) -> String {
    match dst {
        message::Destination::Station { at: Some(at), .. } => {
            format!("@{}", at.split('.').next().unwrap_or(at.as_str()))
        }
        message::Destination::Station { at: None, .. } | message::Destination::Email(_) => {
            String::new()
        }
    }
}

/// Format a mail-for beacon payload from a list of callsigns with unread mail.
///
/// The output is a simple list:
/// ```text
/// Mail for: G8BPQ M0ABC VK2DOT
/// ```
pub(crate) fn format_mail_for_beacon(callsigns: &[urf_mail::message::Recipient]) -> Vec<u8> {
    if callsigns.is_empty() {
        return Vec::new();
    }

    let mut out = String::from("Mail for:");
    for call in callsigns {
        out.push(' ');
        out.push_str(call);
    }
    out.push('\r');
    out.into_bytes()
}

pub fn spawn(
    config: &MailBeaconConfig,
    packet: Arc<urf::packetd::Protocol>,
    station: station::Id,
    messages: message_store::Handle,
    cancel: CancellationToken,
) {
    tokio::spawn(run(config.clone(), station, packet, messages, cancel));
}

async fn run(
    config: MailBeaconConfig,
    src: station::Id,
    packet: Arc<urf::packetd::Protocol>,
    messages: message_store::Handle,
    cancel: CancellationToken,
) {
    let fbb = station::Id::parse("FBB").expect("FBB is an address");
    let mail = station::Id::parse("MAIL").expect("MAIL is an address");
    let mut last = (jiff::Timestamp::UNIX_EPOCH, message::Id(0));
    let mut ticks = super::periodic::Ticks::every(config.every, cancel);
    while ticks.next().await {
        let mut beacons: Vec<(&station::Id, Vec<u8>)> = Vec::new();
        if config.headers {
            let (since, after) = last;
            match messages.bulletins_since(since, after).await {
                Ok(headers) => {
                    if let Some(newest) = headers.last() {
                        last = (newest.readable_at.unwrap_or(since), newest.id);
                        beacons.push((&fbb, format_header_beacon(&headers)));
                    }
                }
                Err(e) => log::warn!("mail beacon: reading the bulletins: {e}"),
            }
        }
        if config.mail_for {
            match messages.who_has_unread().await {
                Ok(calls) => {
                    let payload = format_mail_for_beacon(&calls);
                    if !payload.is_empty() {
                        beacons.push((&mail, payload));
                    }
                }
                Err(e) => log::warn!("mail beacon: reading who has mail: {e}"),
            }
        }
        for (dst, payload) in beacons {
            let ui = Ui { src, dst: *dst, via: &[], ports: &config.ports };
            send(&packet, &format!("mail beacon to {dst}"), &ui, &Bytes::from(payload)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use messagesd::test_util::{Served, served};
    use std::collections::BTreeMap;
    use urf::port;
    use urf::transport::Port;
    use urf_mail::message::{Header, Type};

    fn make_header(id: u32, msg_type: Type, from: &str, to: &str, subject: &str) -> Header {
        // 2024-03-04 16:00:00 UTC
        let created = Timestamp::constant(1_709_568_000, 0);
        let mut header =
            urf_mail::message::testing::header(id, msg_type, from, to, subject, created);
        header.body_length = 100;
        header
    }

    fn make_message(msg_type: Type, from: &str, to: &str, subject: &str) -> urf_mail::message::New {
        let created = Timestamp::constant(1_709_568_000, 0);
        urf_mail::message::testing::new_message(msg_type, from, to, subject, created)
    }

    #[test]
    fn header_beacon_single_message() {
        let headers = vec![make_header(42, Type::Personal, "G8BPQ", "M0ABC", "Test msg")];
        let payload = format_header_beacon(&headers);
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "42     P    100 M0ABC         G8BPQ  240304 Test msg\r42     !!\r"
        );
    }

    #[test]
    fn header_beacon_sentinel_uses_last_id() {
        let headers = vec![
            make_header(10, Type::Personal, "A", "B", "First"),
            make_header(20, Type::Bulletin, "C", "D", "Second"),
        ];
        let payload = format_header_beacon(&headers);
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "10     P    100 B             A      240304 First\r\
             20     B    100 D             C      240304 Second\r\
             20     !!\r"
        );
    }

    #[test]
    fn header_beacon_empty_list() {
        assert_eq!(format_header_beacon(&[]), b"0      !!\r");
    }

    #[test]
    fn mail_for_beacon_basic() {
        let calls = ["G8BPQ", "M0ABC", "VK2DOT"].map(urf_mail::message::testing::recipient);
        let payload = format_mail_for_beacon(&calls);
        let text = String::from_utf8(payload).unwrap();

        assert_eq!(text, "Mail for: G8BPQ M0ABC VK2DOT\r");
    }

    #[test]
    fn mail_for_beacon_empty() {
        let payload = format_mail_for_beacon(&[]);
        assert!(payload.is_empty());
    }

    #[test]
    fn mail_for_beacon_single() {
        let calls = [urf_mail::message::testing::recipient("W1AW")];
        let payload = format_mail_for_beacon(&calls);
        let text = String::from_utf8(payload).unwrap();
        assert_eq!(text, "Mail for: W1AW\r");
    }

    #[test]
    fn a_header_line_has_the_type_of_a_read_message_and_the_first_label_of_its_bbs() {
        let mut hdr = make_header(5, Type::Personal, "A", "B", "Subject");
        hdr.dst = urf_mail::message::testing::station("B", "N7LEM.#NCA.CA.USA.NOAM");
        hdr.read_at = Some(hdr.created);
        assert_eq!(
            String::from_utf8(format_header_beacon(&[hdr])).unwrap(),
            "5      P    100 B     @N7LEM  A      240304 Subject\r5      !!\r"
        );
    }
    fn recording(
        sent: tokio::sync::mpsc::UnboundedSender<(port::Name, station::Id, Vec<u8>)>,
    ) -> urf::packetd::Protocol {
        let (ui, mut uis) = tokio::sync::mpsc::unbounded_channel::<urf::packetd::SentUi>();
        tokio::spawn(async move {
            while let Some(ui) = uis.recv().await {
                let _ = sent.send((ui.port, ui.dst, ui.payload.to_vec()));
            }
        });
        urf::packetd::Protocol::double(urf::packetd::Scripted {
            ports: two_meters(),
            ui: Some(ui),
            ..urf::packetd::Scripted::default()
        })
    }

    fn two_meters() -> BTreeMap<port::Num, Port> {
        let num = port::Num::new(1).unwrap();
        BTreeMap::from([(num, Port { num, name: urf::port::Name::parse("2m").unwrap() })])
    }

    #[tokio::test(start_paused = true)]
    async fn the_beacons_say_what_arrived_and_who_has_mail_and_only_that() {
        let Served { client, stores } = served();
        stores
            .messages
            .create_message(make_message(Type::Bulletin, "N7LEM", "WX", "Storm"), "rain")
            .unwrap();
        stores
            .messages
            .create_message(make_message(Type::Personal, "N7LEM", "K1ABC", "Hi"), "hello")
            .unwrap();
        let (sent, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let config = MailBeaconConfig {
            every: std::time::Duration::from_secs(600),
            ports: vec![urf::port::Name::parse("2m").unwrap()],
            headers: true,
            mail_for: true,
        };
        let cancel = CancellationToken::new();
        spawn(
            &config,
            Arc::new(recording(sent)),
            station::Id::parse("N7LEM").unwrap(),
            client.messages,
            cancel.clone(),
        );

        let fbb = station::Id::parse("FBB").unwrap();
        let mail = station::Id::parse("MAIL").unwrap();
        let header = "1      B      4 WX            N7LEM  240304 Storm\r1      !!\r";
        assert_eq!(
            heard.recv().await.unwrap(),
            (urf::port::Name::parse("2m").unwrap(), fbb, header.as_bytes().to_vec())
        );
        assert_eq!(
            heard.recv().await.unwrap(),
            (urf::port::Name::parse("2m").unwrap(), mail, b"Mail for: K1ABC\r".to_vec())
        );
        assert_eq!(
            heard.recv().await.unwrap(),
            (urf::port::Name::parse("2m").unwrap(), mail, b"Mail for: K1ABC\r".to_vec()),
            "the next beacon repeats who has mail and says nothing of the bulletin already announced"
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_bulletin_released_from_hold_is_in_the_next_beacon() {
        let Served { client, stores } = served();
        let bulletin = |subject| make_message(Type::Bulletin, "N7LEM", "WX", subject);
        let held = urf_mail::message::New { held: true, ..bulletin("Snow") };
        let released = held.created + jiff::SignedDuration::from_mins(1);
        let held = stores.messages.create_message(held, "snow").unwrap();
        stores.messages.create_message(bulletin("Storm"), "rain").unwrap();
        let (sent, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let config = MailBeaconConfig {
            every: std::time::Duration::from_secs(600),
            ports: Vec::new(),
            headers: true,
            mail_for: false,
        };
        let cancel = CancellationToken::new();
        spawn(
            &config,
            Arc::new(recording(sent)),
            station::Id::parse("N7LEM").unwrap(),
            client.messages,
            cancel.clone(),
        );

        let fbb = station::Id::parse("FBB").unwrap();
        let on_two_meters =
            |said: &str| (urf::port::Name::parse("2m").unwrap(), fbb, said.as_bytes().to_vec());
        assert_eq!(
            heard.recv().await.unwrap(),
            on_two_meters("2      B      4 WX            N7LEM  240304 Storm\r2      !!\r")
        );
        stores.messages.unhold_message(held, released).unwrap();
        assert_eq!(
            heard.recv().await.unwrap(),
            on_two_meters("1      B      4 WX            N7LEM  240304 Snow\r1      !!\r")
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_beacon_goes_out_on_a_port_packetd_names_after_it_starts() {
        let Served { client, stores } = served();
        stores
            .messages
            .create_message(make_message(Type::Personal, "N7LEM", "K1ABC", "Hi"), "hello")
            .unwrap();
        let (sent, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let config = MailBeaconConfig {
            every: std::time::Duration::from_secs(600),
            ports: Vec::new(),
            headers: false,
            mail_for: true,
        };
        let cancel = CancellationToken::new();
        spawn(
            &config,
            Arc::new(recording(sent)),
            station::Id::parse("N7LEM").unwrap(),
            client.messages,
            cancel.clone(),
        );

        let mail = station::Id::parse("MAIL").unwrap();
        assert_eq!(
            heard.recv().await.unwrap(),
            (urf::port::Name::parse("2m").unwrap(), mail, b"Mail for: K1ABC\r".to_vec())
        );
        cancel.cancel();
    }
}
