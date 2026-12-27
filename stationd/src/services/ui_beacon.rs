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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc;
    use urf::packetd::{Protocol, ProtocolError, Scripted};
    use urf::port;
    use urf::telemetry::testing::{keep_warnings, warnings_about};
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

    fn frames<'a>(beacon: &'a HeaderBeacon<'_>) -> Vec<(&'a str, u32)> {
        beacon.frames.iter().map(|frame| (frame.payload.as_str(), frame.newest.id.0)).collect()
    }

    fn storm_rain_and_snow() -> [Header; 3] {
        [(1, "Storm"), (2, "Rain"), (3, "Snow")]
            .map(|(id, subject)| make_header(id, Type::Bulletin, "N7LEM", "WX", subject))
    }

    #[test]
    fn header_beacon_single_message() {
        let headers = [make_header(42, Type::Personal, "G8BPQ", "M0ABC", "Test msg")];
        assert_eq!(
            frames(&format_header_beacon(&headers, 256)),
            [("42     P    100 M0ABC         G8BPQ  240304 Test msg\r42     !!\r", 42)]
        );
    }

    #[test]
    fn header_beacon_sentinel_uses_last_id() {
        let headers = [
            make_header(10, Type::Personal, "A", "B", "First"),
            make_header(20, Type::Bulletin, "C", "D", "Second"),
        ];
        assert_eq!(
            frames(&format_header_beacon(&headers, 256)),
            [(
                "10     P    100 B             A      240304 First\r\
                 20     B    100 D             C      240304 Second\r\
                 20     !!\r",
                20
            )]
        );
    }

    #[test]
    fn header_beacon_empty_list() {
        assert_eq!(frames(&format_header_beacon(&[], 256)), [] as [(&str, u32); 0]);
    }

    #[test]
    fn a_header_beacon_longer_than_a_frame_is_divided_at_the_ends_of_lines() {
        assert_eq!(
            frames(&format_header_beacon(&storm_rain_and_snow(), 99)),
            [
                (
                    "1      B    100 WX            N7LEM  240304 Storm\r\
                     2      B    100 WX            N7LEM  240304 Rain\r",
                    2
                ),
                (
                    "3      B    100 WX            N7LEM  240304 Snow\r\
                     3      !!\r",
                    3
                ),
            ]
        );
    }

    #[test]
    fn the_line_that_ends_a_header_beacon_has_a_frame_of_its_own_when_the_last_is_full() {
        assert_eq!(
            frames(&format_header_beacon(&storm_rain_and_snow()[..2], 99)),
            [
                (
                    "1      B    100 WX            N7LEM  240304 Storm\r\
                     2      B    100 WX            N7LEM  240304 Rain\r",
                    2
                ),
                ("2      !!\r", 2),
            ]
        );
    }

    #[test]
    fn a_header_line_longer_than_a_frame_is_left_out_of_the_beacon() {
        let headers = [
            make_header(1, Type::Bulletin, "N7LEM", "WX", "Storm"),
            make_header(2, Type::Bulletin, "N7LEM", "WX", "Storm from the west"),
        ];
        let beacon = format_header_beacon(&headers, 60);
        assert_eq!(
            frames(&beacon),
            [("1      B    100 WX            N7LEM  240304 Storm\r1      !!\r", 1)]
        );
        assert_eq!(beacon.too_long, [&headers[1]]);
    }

    #[test]
    fn mail_for_beacon_basic() {
        let calls = ["G8BPQ", "M0ABC", "VK2DOT"].map(urf_mail::message::testing::recipient);
        assert_eq!(format_mail_for_beacon(&calls, 256), ["Mail for: G8BPQ M0ABC VK2DOT\r"]);
    }

    #[test]
    fn a_mail_for_beacon_longer_than_a_frame_is_divided_between_callsigns() {
        let calls = ["G8BPQ", "M0ABC", "VK2DOT"].map(urf_mail::message::testing::recipient);
        assert_eq!(
            format_mail_for_beacon(&calls, 22),
            ["Mail for: G8BPQ M0ABC\r", "Mail for: VK2DOT\r"]
        );
    }

    #[test]
    fn mail_for_beacon_empty() {
        assert_eq!(format_mail_for_beacon(&[], 256), [] as [String; 0]);
    }

    #[test]
    fn mail_for_beacon_single() {
        let calls = [urf_mail::message::testing::recipient("W1AW")];
        assert_eq!(format_mail_for_beacon(&calls, 256), ["Mail for: W1AW\r"]);
    }

    #[test]
    fn a_header_line_has_the_type_of_a_read_message_and_the_first_label_of_its_bbs() {
        let mut hdr = make_header(5, Type::Personal, "A", "B", "Subject");
        hdr.dst = urf_mail::message::testing::station("B", "N7LEM.#NCA.CA.USA.NOAM");
        hdr.read_at = Some(hdr.created);
        assert_eq!(
            frames(&format_header_beacon(&[hdr], 256)),
            [("5      P    100 B     @N7LEM  A      240304 Subject\r5      !!\r", 5)]
        );
    }

    type Heard = (port::Name, station::Id, Vec<u8>);

    fn recording(sent: mpsc::UnboundedSender<Heard>) -> Protocol {
        refusing(sent, &[("2m", 256)], &[])
    }

    fn refusing(
        sent: mpsc::UnboundedSender<Heard>,
        ports: &[(&str, usize)],
        refused: &'static [usize],
    ) -> Protocol {
        let named = |name: &str| port::Name::parse(name).unwrap();
        let numbered = |(num, &(name, _)): (u16, &(&str, usize))| {
            let num = port::Num::new(num).unwrap();
            (num, Port { num, name: named(name) })
        };
        let sends = AtomicUsize::new(0);
        Protocol::double(Scripted {
            ports: (1..).zip(ports).map(numbered).collect(),
            largest_frames: ports.iter().map(|&(name, largest)| (named(name), largest)).collect(),
            ui: Some(Box::new(move |ui| {
                if refused.contains(&sends.fetch_add(1, Ordering::Relaxed)) {
                    return Err(ProtocolError::Failed("packetd is out of reach".to_owned()));
                }
                let _ = sent.send((ui.port, ui.dst, ui.payload.to_vec()));
                Ok(())
            })),
            ..Scripted::default()
        })
    }

    fn to_fbb<'a>(packet: &'a Protocol, what: &str) -> Ui<'a> {
        Ui {
            packet,
            what: what.to_owned(),
            src: station::Id::parse("N7LEM").unwrap(),
            dst: station::Id::parse("FBB").unwrap(),
            via: &[],
            ports: &[],
        }
    }

    fn heard_on(heard: &mut mpsc::UnboundedReceiver<Heard>) -> Vec<(String, String)> {
        std::iter::from_fn(|| heard.try_recv().ok())
            .map(|(port, _, payload)| (port.to_string(), String::from_utf8(payload).unwrap()))
            .collect()
    }

    fn on(port: &str, said: &str) -> (String, String) {
        (port.to_owned(), said.to_owned())
    }

    #[tokio::test]
    async fn a_header_beacon_is_divided_for_each_port_by_what_that_port_takes() {
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 99), ("70cm", 256)], &[]);
        let bulletins = storm_rain_and_snow();
        let newest = announce_bulletins(&to_fbb(&packet, "mail beacon"), &bulletins).await;
        assert_eq!(newest, Some(&bulletins[2]));
        assert_eq!(
            heard_on(&mut heard),
            [
                on(
                    "2m",
                    "1      B    100 WX            N7LEM  240304 Storm\r\
                     2      B    100 WX            N7LEM  240304 Rain\r"
                ),
                on(
                    "2m",
                    "3      B    100 WX            N7LEM  240304 Snow\r\
                     3      !!\r"
                ),
                on(
                    "70cm",
                    "1      B    100 WX            N7LEM  240304 Storm\r\
                     2      B    100 WX            N7LEM  240304 Rain\r\
                     3      B    100 WX            N7LEM  240304 Snow\r\
                     3      !!\r"
                ),
            ]
        );
    }

    #[tokio::test]
    async fn the_bulletins_after_a_frame_that_was_not_sent_are_not_announced() {
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 60)], &[1]);
        let bulletins = storm_rain_and_snow();
        let newest = announce_bulletins(&to_fbb(&packet, "mail beacon"), &bulletins).await;
        assert_eq!(newest, Some(&bulletins[0]));
        assert_eq!(
            heard_on(&mut heard),
            [on("2m", "1      B    100 WX            N7LEM  240304 Storm\r")]
        );
    }

    #[tokio::test]
    async fn a_bulletin_sent_on_one_of_two_ports_is_announced() {
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 256), ("70cm", 256)], &[0]);
        let bulletins = [make_header(1, Type::Bulletin, "N7LEM", "WX", "Storm")];
        let newest = announce_bulletins(&to_fbb(&packet, "mail beacon"), &bulletins).await;
        assert_eq!(newest, Some(&bulletins[0]));
        assert_eq!(
            heard_on(&mut heard),
            [on("70cm", "1      B    100 WX            N7LEM  240304 Storm\r1      !!\r")]
        );
    }

    #[tokio::test]
    async fn a_warning_names_the_bulletin_whose_line_no_frame_of_the_port_holds() {
        keep_warnings();
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 60)], &[]);
        let bulletins = [make_header(7, Type::Bulletin, "N7LEM", "WX", "Storm from the west")];
        let newest = announce_bulletins(&to_fbb(&packet, "mail beacon LONG"), &bulletins).await;
        assert_eq!(newest, None);
        assert_eq!(heard_on(&mut heard), [] as [(String, String); 0]);
        assert_eq!(
            warnings_about("mail beacon LONG"),
            ["mail beacon LONG leaves out bulletin 7 on port 2m: \
              its line is longer than the 60 bytes of a frame"]
        );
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
        let (sent, mut heard) = mpsc::unbounded_channel();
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
            Timestamp::UNIX_EPOCH,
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
        let (sent, mut heard) = mpsc::unbounded_channel();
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
            Timestamp::UNIX_EPOCH,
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
        let (sent, mut heard) = mpsc::unbounded_channel();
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
            Timestamp::UNIX_EPOCH,
            cancel.clone(),
        );

        let mail = station::Id::parse("MAIL").unwrap();
        assert_eq!(
            heard.recv().await.unwrap(),
            (urf::port::Name::parse("2m").unwrap(), mail, b"Mail for: K1ABC\r".to_vec())
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_bulletin_whose_beacon_was_not_sent_is_in_the_next_one() {
        let Served { client, stores } = served();
        let bulletin = make_message(Type::Bulletin, "N7LEM", "WX", "Storm");
        stores.messages.create_message(bulletin, "rain").unwrap();
        let (sent, mut heard) = mpsc::unbounded_channel();
        let config = MailBeaconConfig {
            every: std::time::Duration::from_secs(600),
            ports: Vec::new(),
            headers: true,
            mail_for: false,
        };
        let cancel = CancellationToken::new();
        spawn(
            &config,
            Arc::new(refusing(sent, &[("2m", 256)], &[0])),
            station::Id::parse("N7LEM").unwrap(),
            client.messages,
            Timestamp::UNIX_EPOCH,
            cancel.clone(),
        );

        let (_, _, payload) = heard.recv().await.unwrap();
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "1      B      4 WX            N7LEM  240304 Storm\r1      !!\r"
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_beacon_announces_the_bulletins_stored_since_the_station_started() {
        let Served { client, stores } = served();
        let before = make_message(Type::Bulletin, "N7LEM", "WX", "Storm");
        let started = before.created + jiff::SignedDuration::from_mins(1);
        let after = urf_mail::message::New {
            created: started + jiff::SignedDuration::from_mins(1),
            ..make_message(Type::Bulletin, "N7LEM", "WX", "Snow")
        };
        stores.messages.create_message(before, "rain").unwrap();
        stores.messages.create_message(after, "snow").unwrap();
        let (sent, mut heard) = mpsc::unbounded_channel();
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
            started,
            cancel.clone(),
        );

        let (_, _, payload) = heard.recv().await.unwrap();
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "2      B      4 WX            N7LEM  240304 Snow\r2      !!\r"
        );
        cancel.cancel();
    }
}
