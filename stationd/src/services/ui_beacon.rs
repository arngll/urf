// SPDX-License-Identifier: ISC

//! FBB-style UI beacon formatting.
//!
//! Produces two kinds of AX.25 UI frame payloads for periodic broadcast:
//!
//! - **Header beacons** (destination `FBB`): Summaries of recent messages,
//!   one per line, terminated by a sentinel line containing `!!`.
//! - **Mail-for beacons** (destination `MAIL`): Lists callsigns that have
//!   unread personal mail waiting.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use bstr::{BString, ByteSlice};
use messagesd_client::message as message_store;
use urf::station;
use urf_config::MailBeaconConfig;
use urf_mail::{message, octets};

use super::beacon::{Outcome, Ui};

pub(crate) const HEADERS_DST: &str = "FBB";
pub(crate) const MAIL_FOR_DST: &str = "MAIL";

const FIRST_BEACON_FRAMES: usize = 4;

#[derive(Clone, Copy)]
enum Bulletins<'a> {
    OnHand(&'a [message::Header]),
    New(&'a [message::Header]),
}

struct HeaderBeacon<'a> {
    frames: Vec<HeaderFrame<'a>>,
    too_long: Vec<&'a message::Header>,
}

struct HeaderFrame<'a> {
    payload: BString,
    newest: &'a message::Header,
}

/// Format header beacon payloads from recent message headers.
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
fn format_header_beacon(headers: &[message::Header], paclen: usize) -> HeaderBeacon<'_> {
    let mut frames = Vec::new();
    let mut too_long = Vec::new();
    for hdr in headers {
        let line = header_line(hdr);
        if line.len() > paclen {
            too_long.push(hdr);
        } else {
            add_line(&mut frames, &line, hdr, paclen);
        }
    }
    // Sentinel line
    if let Some(newest) = frames.last().map(|frame| frame.newest) {
        let last = format!("{:<6} !!\r", newest.id.0);
        add_line(&mut frames, last.as_bytes(), newest, paclen);
    }
    HeaderBeacon { frames, too_long }
}

fn newest_that_fit(bulletins: &[message::Header], paclen: usize) -> &[message::Header] {
    (0..bulletins.len())
        .rev()
        .map(|first| &bulletins[first..])
        .take_while(|newest| {
            format_header_beacon(newest, paclen).frames.len() <= FIRST_BEACON_FRAMES
        })
        .last()
        .unwrap_or_default()
}

fn add_line<'a>(
    frames: &mut Vec<HeaderFrame<'a>>,
    line: &[u8],
    newest: &'a message::Header,
    paclen: usize,
) {
    match frames.last_mut() {
        Some(frame) if frame.payload.len() + line.len() <= paclen => {
            frame.payload.extend_from_slice(line);
            frame.newest = newest;
        }
        _ => frames.push(HeaderFrame { payload: line.into(), newest }),
    }
}

fn header_line(hdr: &message::Header) -> BString {
    let begun = format!("{:<6} {} {:>6} ", hdr.id.0, hdr.msg_type.as_char(), hdr.body_length);
    let to = octets::padded(hdr.dst.columns().to.as_bstr(), 6);
    let from = octets::padded(hdr.from.to_bstring().as_bstr(), 6);
    let created = format!(" {} ", urf::time::utc(hdr.created, "%y%m%d"));
    bstr::concat([
        begun.as_bytes(),
        &to,
        &octets::padded(at_bbs(&hdr.dst).as_bstr(), 7),
        b" ",
        &from,
        created.as_bytes(),
        &hdr.subject,
        b"\r",
    ])
    .into()
}

fn at_bbs(dst: &message::Destination) -> BString {
    match dst {
        message::Destination::Station { at: Some(at), .. } => {
            octets::between("@", at.split_str(".").next().unwrap_or_default(), "")
        }
        message::Destination::Station { at: None, .. } | message::Destination::Email(_) => {
            BString::default()
        }
    }
}

/// Format mail-for beacon payloads from a list of callsigns with unread mail.
///
/// Each payload is a simple list:
/// ```text
/// Mail for: G8BPQ M0ABC VK2DOT
/// ```
fn format_mail_for_beacon(callsigns: &[message::Recipient], paclen: usize) -> Vec<BString> {
    let mut lists: Vec<BString> = Vec::new();
    for call in callsigns {
        let name = octets::between(" ", &**call, "");
        match lists.last_mut() {
            Some(list) if list.len() + name.len() + "\r".len() <= paclen => {
                list.extend_from_slice(&name);
            }
            _ => lists.push(octets::between("Mail for:", name, "")),
        }
    }
    lists.into_iter().map(|list| octets::between("", list, "\r")).collect()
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
    let to = |dst: &str| Ui {
        packet: &packet,
        what: format!("mail beacon to {dst}"),
        src,
        dst: dst.parse::<station::Id>().expect("FBB and MAIL are addresses"),
        via: &[],
        ports: &config.ports,
    };
    let (fbb, mail) = (to(HEADERS_DST), to(MAIL_FOR_DST));
    let mut last = None;
    let mut ticks = super::periodic::Ticks::every(config.every, cancel);
    while ticks.next().await {
        if config.headers {
            let (since, after) = last.unwrap_or((jiff::Timestamp::UNIX_EPOCH, message::Id(0)));
            match messages.bulletins_since(since, after).await {
                Ok(listed) if listed.is_empty() => {}
                Ok(listed) => {
                    let bulletins = match last {
                        None => Bulletins::OnHand(&listed),
                        Some(_) => Bulletins::New(&listed),
                    };
                    if let Some(newest) = announce_bulletins(&fbb, bulletins).await {
                        last = Some((newest.readable_at.unwrap_or(since), newest.id));
                    }
                }
                Err(e) => log::warn!("mail beacon: reading the bulletins: {e}"),
            }
        }
        if config.mail_for {
            match messages.who_has_unread().await {
                Ok(callsigns) => announce_mail(&mail, &callsigns).await,
                Err(e) => log::warn!("mail beacon: reading who has mail: {e}"),
            }
        }
    }
}

async fn announce_bulletins<'a>(
    ui: &Ui<'_>,
    bulletins: Bulletins<'a>,
) -> Option<&'a message::Header> {
    let mut announced = Vec::new();
    for port in ui.offered_ports() {
        let Some(paclen) = ui.paclen(&port).await else { continue };
        let headers = match bulletins {
            Bulletins::OnHand(on_hand) => newest_that_fit(on_hand, paclen),
            Bulletins::New(new) => new,
        };
        let beacon = format_header_beacon(headers, paclen);
        for bulletin in beacon.too_long {
            log::warn!(
                "{} leaves out bulletin {} on port {port}: \
                 its line is longer than the port's paclen of {paclen} bytes",
                ui.what,
                bulletin.id
            );
        }
        for frame in beacon.frames {
            match ui.send_on(&port, Vec::from(frame.payload).into()).await {
                Outcome::Sent => announced.push(frame.newest),
                Outcome::NotSent => break,
            }
        }
    }
    announced.into_iter().max_by_key(|bulletin| (bulletin.readable_at, bulletin.id))
}

async fn announce_mail(ui: &Ui<'_>, callsigns: &[message::Recipient]) {
    if callsigns.is_empty() {
        return;
    }
    for port in ui.offered_ports() {
        let Some(paclen) = ui.paclen(&port).await else { continue };
        for payload in format_mail_for_beacon(callsigns, paclen) {
            ui.send_on(&port, Vec::from(payload).into()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use messagesd::test_util::{Served, served};
    use std::num::NonZeroU16;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::{broadcast, mpsc};
    use urf::packet::double::{Double, serve_at};
    use urf::packet::link;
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
        beacon
            .frames
            .iter()
            .map(|frame| (std::str::from_utf8(&frame.payload).unwrap(), frame.newest.id.0))
            .collect()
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
    fn a_beacon_has_the_octets_of_the_header_as_they_are_stored() {
        let mut hdr = make_header(7, Type::Bulletin, "N7LEM", "WX", "");
        hdr.dst = urf_mail::message::testing::station(b"J\xD6RG", b"M\xDCNCHEN");
        hdr.subject = b"Tr\xE8s bien".into();
        let beacon = format_header_beacon(std::slice::from_ref(&hdr), 256);
        let [frame] = &beacon.frames[..] else { panic!("{} frames", beacon.frames.len()) };
        assert_eq!(
            frame.payload,
            b"7      B    100 J\xD6RG  @M\xDCNCHEN N7LEM  240304 Tr\xE8s bien\r7      !!\r"
        );
        let waiting = [urf_mail::message::testing::recipient(b"J\xD6RG")];
        assert_eq!(format_mail_for_beacon(&waiting, 256), [&b"Mail for: J\xD6RG\r"[..]]);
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
        ports: &[(&str, u16)],
        refused: &'static [usize],
    ) -> Protocol {
        let named = |name: &str| name.parse::<port::Name>().unwrap();
        let numbered = |(num, &(name, _)): (u16, &(&str, u16))| {
            let num = port::Num::new(num).unwrap();
            (num, Port { num, name: named(name) })
        };
        let sends = AtomicUsize::new(0);
        Protocol::double(Scripted {
            ports: (1..).zip(ports).map(numbered).collect(),
            paclens: ports
                .iter()
                .map(|&(name, paclen)| (named(name), NonZeroU16::new(paclen).unwrap()))
                .collect(),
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
            src: "N7LEM".parse::<station::Id>().unwrap(),
            dst: "FBB".parse::<station::Id>().unwrap(),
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
    async fn a_header_beacon_is_divided_for_each_port_by_its_paclen() {
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 99), ("70cm", 256)], &[]);
        let bulletins = storm_rain_and_snow();
        let newest =
            announce_bulletins(&to_fbb(&packet, "mail beacon"), Bulletins::New(&bulletins)).await;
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
    async fn beacons_on_a_port_whose_paclen_is_160_and_largest_frame_256_have_160_bytes_at_most() {
        let (double, recorder) = Double::recording();
        recorder.ports_as(vec![link::Port {
            name: "2m".parse::<port::Name>().unwrap(),
            offers: link::Offers::Wire,
            bit_rate: 1200,
            largest_frame: 256,
            largest_arngll_packet: NonZeroU16::new(256).unwrap(),
            paclen: NonZeroU16::new(160).unwrap(),
            arngll_protocol: None,
            loss: None,
            occupancy: None,
            effective_packet_size: None,
        }]);
        let packet = Protocol::attach(&serve_at(double).await, broadcast::channel(4).0);
        packet.until_attached().await;
        let waiting: Vec<_> = ('A'..='Z')
            .map(|last| urf_mail::message::testing::recipient(format!("N7LE{last}")))
            .collect();
        announce_mail(&to_fbb(&packet, "mail beacon"), &waiting).await;
        let bulletins =
            [1, 2, 3, 4].map(|id| make_header(id, Type::Bulletin, "N7LEM", "WX", "Storm"));
        announce_bulletins(&to_fbb(&packet, "mail beacon"), Bulletins::New(&bulletins)).await;
        let lengths: Vec<usize> = recorder
            .sent()
            .into_iter()
            .map(|sent| match sent.packet {
                Some(packet_api::v1::send_pkt_request::Packet::Ax25(ui)) => ui.info.len(),
                other => panic!("not a UI frame: {other:?}"),
            })
            .collect();
        assert_eq!(lengths, [160, 16, 150, 60]);
    }

    #[tokio::test]
    async fn the_bulletins_after_a_frame_that_was_not_sent_are_not_announced() {
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 60)], &[1]);
        let bulletins = storm_rain_and_snow();
        let newest =
            announce_bulletins(&to_fbb(&packet, "mail beacon"), Bulletins::New(&bulletins)).await;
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
        let newest =
            announce_bulletins(&to_fbb(&packet, "mail beacon"), Bulletins::New(&bulletins)).await;
        assert_eq!(newest, Some(&bulletins[0]));
        assert_eq!(
            heard_on(&mut heard),
            [on("70cm", "1      B    100 WX            N7LEM  240304 Storm\r1      !!\r")]
        );
    }

    #[tokio::test]
    async fn a_warning_names_the_bulletin_whose_line_is_longer_than_the_ports_paclen() {
        keep_warnings();
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 60)], &[]);
        let bulletins = [make_header(7, Type::Bulletin, "N7LEM", "WX", "Storm from the west")];
        let newest =
            announce_bulletins(&to_fbb(&packet, "mail beacon LONG"), Bulletins::New(&bulletins))
                .await;
        assert_eq!(newest, None);
        assert_eq!(heard_on(&mut heard), [] as [(String, String); 0]);
        assert_eq!(
            warnings_about("mail beacon LONG"),
            ["mail beacon LONG leaves out bulletin 7 on port 2m: \
              its line is longer than the port's paclen of 60 bytes"]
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
            ports: vec!["2m".parse::<urf::port::Name>().unwrap()],
            headers: true,
            mail_for: true,
        };
        let cancel = CancellationToken::new();
        spawn(
            &config,
            Arc::new(recording(sent)),
            "N7LEM".parse::<station::Id>().unwrap(),
            client.messages,
            cancel.clone(),
        );

        let fbb = "FBB".parse::<station::Id>().unwrap();
        let mail = "MAIL".parse::<station::Id>().unwrap();
        let header = "1      B      4 WX            N7LEM  240304 Storm\r1      !!\r";
        assert_eq!(
            heard.recv().await.unwrap(),
            ("2m".parse::<urf::port::Name>().unwrap(), fbb, header.as_bytes().to_vec())
        );
        assert_eq!(
            heard.recv().await.unwrap(),
            ("2m".parse::<urf::port::Name>().unwrap(), mail, b"Mail for: K1ABC\r".to_vec())
        );
        assert_eq!(
            heard.recv().await.unwrap(),
            ("2m".parse::<urf::port::Name>().unwrap(), mail, b"Mail for: K1ABC\r".to_vec()),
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
            "N7LEM".parse::<station::Id>().unwrap(),
            client.messages,
            cancel.clone(),
        );

        let fbb = "FBB".parse::<station::Id>().unwrap();
        let on_two_meters =
            |said: &str| ("2m".parse::<urf::port::Name>().unwrap(), fbb, said.as_bytes().to_vec());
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
            "N7LEM".parse::<station::Id>().unwrap(),
            client.messages,
            cancel.clone(),
        );

        let mail = "MAIL".parse::<station::Id>().unwrap();
        assert_eq!(
            heard.recv().await.unwrap(),
            ("2m".parse::<urf::port::Name>().unwrap(), mail, b"Mail for: K1ABC\r".to_vec())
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
            "N7LEM".parse::<station::Id>().unwrap(),
            client.messages,
            cancel.clone(),
        );

        let (_, _, payload) = heard.recv().await.unwrap();
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "1      B      4 WX            N7LEM  240304 Storm\r1      !!\r"
        );
        cancel.cancel();
    }

    #[tokio::test]
    async fn the_newest_bulletins_on_hand_are_announced_in_at_most_four_frames_on_each_port() {
        let (sent, mut heard) = mpsc::unbounded_channel();
        let packet = refusing(sent, &[("2m", 60), ("70cm", 256)], &[]);
        let bulletins =
            [1, 2, 3, 4, 5, 6].map(|id| make_header(id, Type::Bulletin, "N7LEM", "WX", "Storm"));
        let on_hand = Bulletins::OnHand(&bulletins);
        let newest = announce_bulletins(&to_fbb(&packet, "mail beacon"), on_hand).await;
        assert_eq!(newest, Some(&bulletins[5]));
        assert_eq!(
            heard_on(&mut heard),
            [
                on("2m", "3      B    100 WX            N7LEM  240304 Storm\r"),
                on("2m", "4      B    100 WX            N7LEM  240304 Storm\r"),
                on("2m", "5      B    100 WX            N7LEM  240304 Storm\r"),
                on("2m", "6      B    100 WX            N7LEM  240304 Storm\r6      !!\r"),
                on(
                    "70cm",
                    "1      B    100 WX            N7LEM  240304 Storm\r\
                     2      B    100 WX            N7LEM  240304 Storm\r\
                     3      B    100 WX            N7LEM  240304 Storm\r\
                     4      B    100 WX            N7LEM  240304 Storm\r\
                     5      B    100 WX            N7LEM  240304 Storm\r"
                ),
                on("70cm", "6      B    100 WX            N7LEM  240304 Storm\r6      !!\r"),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_beacon_has_the_newest_bulletins_on_hand_and_the_next_has_every_new_one() {
        let Served { client, stores } = served();
        let store = |subject: &str| {
            let bulletin = make_message(Type::Bulletin, "N7LEM", "WX", subject);
            stores.messages.create_message(bulletin, "rain").unwrap();
        };
        for _ in 1..=5 {
            store("Storm");
        }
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
            Arc::new(refusing(sent, &[("2m", 60)], &[])),
            "N7LEM".parse::<station::Id>().unwrap(),
            client.messages,
            cancel.clone(),
        );

        for expected in [
            "2      B      4 WX            N7LEM  240304 Storm\r",
            "3      B      4 WX            N7LEM  240304 Storm\r",
            "4      B      4 WX            N7LEM  240304 Storm\r",
            "5      B      4 WX            N7LEM  240304 Storm\r5      !!\r",
        ] {
            let (_, _, payload) = heard.recv().await.unwrap();
            assert_eq!(String::from_utf8(payload).unwrap(), expected);
        }
        for _ in 6..=10 {
            store("Snow");
        }
        for expected in [
            "6      B      4 WX            N7LEM  240304 Snow\r",
            "7      B      4 WX            N7LEM  240304 Snow\r",
            "8      B      4 WX            N7LEM  240304 Snow\r",
            "9      B      4 WX            N7LEM  240304 Snow\r",
            "10     B      4 WX            N7LEM  240304 Snow\r10     !!\r",
        ] {
            let (_, _, payload) = heard.recv().await.unwrap();
            assert_eq!(String::from_utf8(payload).unwrap(), expected);
        }
        cancel.cancel();
    }
}
