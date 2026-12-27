// SPDX-License-Identifier: ISC

//! What a White Pages broadcast contains.
//!
//! Design: [white-pages](/docs/userd/design/white-pages.md)

use bstr::{BStr, BString};
use jiff::{SignedDuration, Timestamp};

use urf::station;
use urf_mail::message;
use userd_client::wp::{self, Handle};

const BROADCAST_LIMIT: usize = 100_000;
/// The maximum age of a change that a broadcast includes.
pub const BROADCAST_AGE: SignedDuration = SignedDuration::from_hours(5 * 24);

#[derive(Debug, PartialEq, Eq)]
pub struct Broadcast {
    pub body: BString,
    pub records: Vec<wp::Record>,
}

pub async fn composed(
    wp: &Handle,
    max_age: SignedDuration,
    now: Timestamp,
) -> Result<Option<Broadcast>, userd_client::Error> {
    Ok(create_broadcast(wp.all_records().await?, max_age, now))
}

fn said_or_unknown(text: &[u8]) -> &[u8] {
    if text.is_empty() { b"?" } else { text }
}

fn broadcast_line(record: &wp::Record) -> BString {
    let date = urf::time::utc(record.last_modified.unwrap_or(Timestamp::UNIX_EPOCH), "%y%m%d");
    let mut zip = record.first_zip.clone();
    zip.retain(|octet| !octet.is_ascii_whitespace());
    let mut names = record.name.split(u8::is_ascii_whitespace);
    let first_name = names.find(|name| !name.is_empty()).unwrap_or_default();
    let home = record.first_homebbs.as_deref().unwrap_or_default();
    bstr::concat([
        format!("On {date} {}/{} @ ", record.callsign, record.wp_type).as_bytes(),
        home,
        b" zip ",
        said_or_unknown(&zip),
        b" ",
        said_or_unknown(first_name),
        b" ",
        said_or_unknown(&record.first_qth),
        b"\r\n",
    ])
    .into()
}

pub fn create_broadcast(
    records: impl IntoIterator<Item = wp::Record>,
    max_age: SignedDuration,
    now: Timestamp,
) -> Option<Broadcast> {
    let oldest = now.checked_sub(max_age).unwrap_or(Timestamp::MIN);
    let mut said = Broadcast { body: BString::default(), records: Vec::new() };
    let worth_saying = |record: &wp::Record| {
        record.changed
            && record.last_modified.is_some_and(|modified| modified >= oldest)
            && record.first_homebbs.is_some()
    };
    for record in records.into_iter().filter(worth_saying) {
        said.body.extend_from_slice(&broadcast_line(&record));
        said.records.push(record);
        if said.body.len() > BROADCAST_LIMIT {
            break;
        }
    }
    (!said.records.is_empty()).then_some(said)
}

/// Build the bulletin that carries a broadcast to one address.
pub fn broadcast_message(
    from: &station::Id,
    to: &urf_config::WpAddress,
    body: &BStr,
    now: Timestamp,
) -> (message::New, BString) {
    let header = message::New {
        msg_type: message::Type::Bulletin,
        from: from.into(),
        dst: message::Destination::Station { to: to.to.clone(), at: to.at.clone() },
        bid: None,
        subject: "WP Update".into(),
        created: now,
        attachments: Vec::new(),
        held: false,
    };
    (header, body.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wp::message::{WpUpdateEntry, parse_wp_message};
    use urf::station::testing::who;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn make_record(call: &str) -> wp::Record {
        wp::Record::new(wp::callsign(call).unwrap())
    }

    fn user_info(name: &str, homebbs: &str, qth: &str, zip: &str) -> wp::UpdateInfo {
        wp::UpdateInfo {
            name: Some(name.into()),
            homebbs: message::At::new(homebbs),
            qth: Some(qth.into()),
            zip: Some(zip.into()),
        }
    }

    #[tokio::test]
    async fn a_broadcast_says_every_changed_record_with_a_home_bbs() {
        let wp = userd::test_util::served().client.wp;
        wp.update(
            &who("N7LEM"),
            wp::Type::User,
            &user_info("Dan", "W1AW", "Seattle", "98101"),
            ts(19737 * 86400),
        )
        .await
        .unwrap();
        wp.update(&who("VK2DOT"), wp::Type::Guessed, &wp::UpdateInfo::default(), ts(19737 * 86400))
            .await
            .unwrap();
        assert_eq!(
            composed(&wp, SignedDuration::MAX, ts(19737 * 86400))
                .await
                .unwrap()
                .map(|said| said.body),
            Some("On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n".into())
        );
    }

    #[tokio::test]
    async fn a_record_is_broadcast_until_it_is_cleared_as_said() {
        let wp = userd::test_util::served().client.wp;
        wp.update(&who("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), ts(1000))
            .await
            .unwrap();
        let broadcast = async || composed(&wp, SignedDuration::MAX, ts(1000)).await.unwrap();
        let said = broadcast().await.unwrap();
        assert_eq!(said.body, "On 700101 N7LEM/U @ W1AW zip ? Dan ?\r\n");
        wp.clear_changed(&said.records).await.unwrap();
        assert_eq!(broadcast().await, None);
    }

    #[tokio::test]
    async fn a_promotion_is_a_change_dated_now_so_a_broadcast_includes_it() {
        let wp = userd::test_util::served().client.wp;
        let heard = ts(1_700_000_000);
        for home in ["OLD", "W1AW"] {
            let info = wp::UpdateInfo {
                name: Some("Hiram".into()),
                homebbs: message::At::new(home),
                ..Default::default()
            };
            wp.update(&who("N7LEM"), wp::Type::Guessed, &info, heard).await.unwrap();
        }
        let now = ts(1_705_276_800);
        wp.housekeeping(now).await.unwrap();
        assert_eq!(
            composed(&wp, BROADCAST_AGE, now).await.unwrap().map(|said| said.body),
            Some("On 240115 N7LEM/G @ W1AW zip ? Hiram ?\r\n".into())
        );
    }

    #[test]
    fn broadcast_generates_body() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.name = "Hiram".into();
        rec.first_qth = "Newington".into();
        rec.first_zip = "06111".into();
        rec.wp_type = wp::Type::User;
        rec.changed = true;
        rec.last_modified = Some(ts(1_705_276_800));

        let body =
            create_broadcast([rec], SignedDuration::from_hours(5 * 24), ts(1_705_276_800 + 100))
                .unwrap()
                .body;
        assert_eq!(body, "On 240115 N7LEM/U @ W1AW zip 06111 Hiram Newington\r\n");
    }

    #[test]
    fn broadcast_none_when_no_changes() {
        let rec = make_record("N7LEM");
        assert!(create_broadcast([rec], SignedDuration::from_hours(5 * 24), ts(2000)).is_none());
    }

    #[test]
    fn broadcast_skips_old_records() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.changed = true;
        rec.last_modified = Some(ts(100));

        assert!(
            create_broadcast([rec], SignedDuration::from_hours(5 * 24), ts(1_000_000)).is_none()
        );
    }

    #[test]
    fn a_broadcast_line_dates_a_record_by_when_it_last_changed() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.name = "Dan".into();
        rec.first_qth = "Seattle".into();
        rec.first_zip = "98101".into();
        rec.wp_type = wp::Type::User;
        rec.last_modified = Some(ts(19737 * 86400));
        rec.changed = true;

        assert_eq!(
            create_broadcast([rec], SignedDuration::MAX, ts(19737 * 86400)).unwrap().body,
            "On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n"
        );
    }

    #[test]
    fn a_broadcast_line_has_one_word_for_the_postal_code_and_one_for_the_name() {
        let record = wp::Record {
            name: "Dan Cross".into(),
            wp_type: wp::Type::User,
            changed: true,
            last_modified: Some(ts(19737 * 86400)),
            first_homebbs: message::At::new("W1AW"),
            first_zip: "SW1A 1AA".into(),
            first_qth: "Seattle".into(),
            ..make_record("KZ2X")
        };

        let said = create_broadcast([record], SignedDuration::MAX, ts(19737 * 86400)).unwrap();

        assert_eq!(said.body, "On 240115 KZ2X/U @ W1AW zip SW1A1AA Dan Seattle\r\n");
        assert_eq!(
            parse_wp_message(&said.body),
            [WpUpdateEntry {
                callsign: who("KZ2X"),
                wp_type: wp::Type::User,
                homebbs: message::At::new("W1AW"),
                zip: "SW1A1AA".into(),
                name: "Dan".into(),
                qth: "Seattle".into(),
                timestamp: Some(ts(19737 * 86400)),
            }]
        );
    }

    #[test]
    fn a_broadcast_says_a_name_and_a_qth_as_the_octets_they_are() {
        let record = wp::Record {
            name: b"Ren\xE9 M\xFCller".into(),
            wp_type: wp::Type::User,
            changed: true,
            last_modified: Some(ts(19737 * 86400)),
            first_homebbs: message::At::new(b"M\xDCLLER"),
            first_zip: b"\xFC8 1".into(),
            first_qth: b"Tr\xE8s loin".into(),
            ..make_record("KZ2X")
        };

        let said = create_broadcast([record], SignedDuration::MAX, ts(19737 * 86400)).unwrap();

        assert_eq!(said.body, b"On 240115 KZ2X/U @ M\xDCLLER zip \xFC81 Ren\xE9 Tr\xE8s loin\r\n");
    }

    #[test]
    fn a_broadcast_names_the_records_it_says_and_not_those_past_its_limit() {
        let records = ["K1ABC", "N7LEM", "W1AW"].map(|call| wp::Record {
            first_homebbs: message::At::new("W1AW"),
            first_qth: "x".repeat(60_000).into(),
            last_modified: Some(ts(1000)),
            changed: true,
            ..make_record(call)
        });

        let said = create_broadcast(records, SignedDuration::MAX, ts(1000)).unwrap().records;

        let calls: Vec<_> = said.iter().map(|record| record.callsign.as_str()).collect();
        assert_eq!(calls, ["K1ABC", "N7LEM"]);
    }

    #[test]
    fn a_broadcast_is_a_bulletin_titled_wp_update() {
        let to: urf_config::WpAddress = "WP@W1AW".parse().unwrap();
        let from = "N7LEM".parse::<station::Id>().unwrap();
        let body = "On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n";

        let (header, text) = broadcast_message(&from, &to, body.into(), ts(1000));

        assert_eq!(
            header,
            message::New {
                msg_type: message::Type::Bulletin,
                from: urf_mail::message::testing::originator("N7LEM"),
                dst: urf_mail::message::testing::station("WP", "W1AW"),
                bid: None,
                subject: "WP Update".into(),
                created: ts(1000),
                attachments: Vec::new(),
                held: false,
            }
        );
        assert_eq!(text, body);
    }
}
