// SPDX-License-Identifier: MIT

//! FBB-style UI beacon formatting.
//!
//! Produces two kinds of AX.25 UI frame payloads for periodic broadcast:
//!
//! - **Header beacons** (destination `FBB`): Summaries of recent messages,
//!   one per line, terminated by a sentinel line containing `!!`.
//! - **Mail-for beacons** (destination `MAIL`): Lists callsigns that have
//!   unread personal mail waiting.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use crate::core::transport::{Connector, Port, numbered};
use crate::store::message as message_store;
use crate::types::config::MailBeaconConfig;
use crate::types::{message, port, station};

/// Format a header beacon payload from recent message headers.
///
/// Each message is formatted as:
/// ```text
/// <id> <type> <length> <to>    <at>     <from>   <ddmmyy> <subject>
/// ```
///
/// The beacon ends with a sentinel line:
/// ```text
/// <last_id> !!
/// ```
///
/// Returns the formatted payload bytes (suitable for a UI frame body).
pub(crate) fn format_header_beacon(headers: &[message::Header]) -> Vec<u8> {
    let mut out = String::new();

    for hdr in headers {
        let status_char = hdr.status().as_char();
        let ts = crate::types::time::utc(hdr.created, "%d%m%y");
        let columns = hdr.dst.columns();

        let _ = write!(
            out,
            "{:<6} {} {:>6} {:<6}{:<7} {:<6} {} {}\r",
            hdr.id.0,
            status_char,
            hdr.body_length,
            columns.to,
            columns.at,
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

/// Format a mail-for beacon payload from a list of callsigns with unread mail.
///
/// The output is a simple list:
/// ```text
/// Mail for: G8BPQ M0ABC VK2DOT
/// ```
///
/// Returns the formatted payload bytes (suitable for a UI frame body).
pub(crate) fn format_mail_for_beacon(callsigns: &[crate::types::message::Recipient]) -> Vec<u8> {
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
    connector: Arc<dyn Connector>,
    station: station::Id,
    offered: &BTreeMap<port::Num, Port>,
    messages: message_store::Handle,
    cancel: CancellationToken,
) -> bool {
    let on: Vec<port::Name> = if config.ports.is_empty() {
        offered.values().map(|port| port.name.clone()).collect()
    } else {
        config
            .ports
            .iter()
            .filter(|name| {
                if numbered(offered, name).is_some() {
                    true
                } else {
                    log::warn!("mail beacon: this engine offers no port named {name:?}");
                    false
                }
            })
            .cloned()
            .collect()
    };
    if on.is_empty() {
        log::warn!("mail beacon: no port to send on");
        return false;
    }
    tokio::spawn(run(config.clone(), station, on, connector, messages, cancel));
    true
}

async fn run(
    config: MailBeaconConfig,
    src: station::Id,
    ports: Vec<port::Name>,
    connector: Arc<dyn Connector>,
    messages: message_store::Handle,
    cancel: CancellationToken,
) {
    let fbb = station::Id::parse("FBB").expect("FBB is a callsign");
    let mail = station::Id::parse("MAIL").expect("MAIL is a callsign");
    let mut tick = tokio::time::interval(config.every);
    tick.tick().await;
    let mut last = message::Id(0);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = tick.tick() => {}
        }
        let mut beacons: Vec<(&station::Id, Vec<u8>)> = Vec::new();
        if config.headers {
            match messages.bulletins_since(last) {
                Ok(headers) => {
                    if let Some(newest) = headers.last() {
                        last = newest.id;
                        beacons.push((&fbb, format_header_beacon(&headers)));
                    }
                }
                Err(e) => log::warn!("mail beacon: reading the bulletins: {e}"),
            }
        }
        if config.mail_for {
            match messages.who_has_unread() {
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
            for port in &ports {
                let sent = connector
                    .send_ui(port, src.clone(), dst.clone(), &[], Bytes::from(payload.clone()))
                    .await;
                match sent {
                    Ok(()) => log::debug!("mail beacon to {dst} sent on port {port}"),
                    Err(e) => log::debug!("mail beacon to {dst} on port {port}: {e}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::{Header, Type};
    use jiff::Timestamp;

    fn make_header(id: u32, msg_type: Type, from: &str, to: &str, subject: &str) -> Header {
        // 2024-03-04 16:00:00 UTC
        let created = Timestamp::constant(1_709_568_000, 0);
        let mut header = crate::test_util::header(id, msg_type, from, to, subject, created);
        header.body_length = 100;
        header
    }

    #[test]
    fn header_beacon_single_message() {
        let headers = vec![make_header(42, Type::Personal, "G8BPQ", "M0ABC", "Test msg")];
        let payload = format_header_beacon(&headers);
        assert_eq!(
            String::from_utf8(payload).unwrap(),
            "42     N    100 M0ABC         G8BPQ  040324 Test msg\r42     !!\r"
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
            "10     N    100 B             A      040324 First\r\
             20     N    100 D             C      040324 Second\r\
             20     !!\r"
        );
    }

    #[test]
    fn header_beacon_empty_list() {
        assert_eq!(format_header_beacon(&[]), b"0      !!\r");
    }

    #[test]
    fn mail_for_beacon_basic() {
        let calls = vec!["G8BPQ".into(), "M0ABC".into(), "VK2DOT".into()];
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
        let calls = vec!["W1AW".into()];
        let payload = format_mail_for_beacon(&calls);
        let text = String::from_utf8(payload).unwrap();
        assert_eq!(text, "Mail for: W1AW\r");
    }

    #[test]
    fn header_beacon_shows_status_char() {
        let mut hdr = make_header(5, Type::Personal, "A", "B", "Subject");
        hdr.killed = true;
        assert_eq!(
            String::from_utf8(format_header_beacon(&[hdr])).unwrap(),
            "5      K    100 B             A      040324 Subject\r5      !!\r"
        );
    }
    struct Recording(
        tokio::sync::mpsc::UnboundedSender<(port::Name, station::Id, Vec<u8>)>,
        BTreeMap<port::Num, Port>,
    );

    fn two_meters() -> BTreeMap<port::Num, Port> {
        let num = port::Num::new(1).unwrap();
        BTreeMap::from([(
            num,
            Port {
                num,
                name: "2m".into(),
                station: None,
                modem: "tw".to_owned(),
                channel: "2m".to_owned(),
            },
        )])
    }

    #[async_trait::async_trait]
    impl Connector for Recording {
        async fn connect(
            &self,
            endpoint: crate::core::transport::Endpoint,
        ) -> Result<crate::core::transport::Established, crate::core::transport::EngineError>
        {
            panic!("a beacon places no call, yet {endpoint} was dialled")
        }

        async fn send_ui(
            &self,
            port: &port::Name,
            _src: station::Id,
            dst: station::Id,
            _path: &[station::Id],
            payload: Bytes,
        ) -> Result<(), crate::core::transport::EngineError> {
            let _ = self.0.send((port.to_owned(), dst, payload.to_vec()));
            Ok(())
        }

        fn ports(&self) -> BTreeMap<port::Num, Port> {
            self.1.clone()
        }

        async fn routes(
            &self,
        ) -> Result<crate::types::netrom::routing::Tables, crate::core::transport::EngineError>
        {
            Err(crate::core::transport::EngineError::NoBackend)
        }

        async fn status(
            &self,
        ) -> Result<crate::core::transport::Status, crate::core::transport::EngineError> {
            Err(crate::core::transport::EngineError::NoBackend)
        }

        fn listen(&self, _router: Arc<dyn crate::core::session::Router>) {}
    }

    #[tokio::test(start_paused = true)]
    async fn the_beacons_say_what_arrived_and_who_has_mail_and_only_that() {
        let store = message_store::Handle::open(
            std::path::Path::new(":memory:"),
            &crate::test_util::test_call(),
        )
        .unwrap();
        store
            .create_message(make_header(0, Type::Bulletin, "N7LEM", "WX", "Storm"), "rain")
            .unwrap();
        store
            .create_message(make_header(0, Type::Personal, "N7LEM", "K1ABC", "Hi"), "hello")
            .unwrap();
        let (sent, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let num = port::Num::new(1).unwrap();
        let offered = BTreeMap::from([(
            num,
            Port {
                num,
                name: "2m".into(),
                station: None,
                modem: "tw".to_owned(),
                channel: "2m".to_owned(),
            },
        )]);
        let config = MailBeaconConfig {
            every: std::time::Duration::from_secs(600),
            ports: vec!["2m".into()],
            headers: true,
            mail_for: true,
        };
        let cancel = CancellationToken::new();
        assert!(spawn(
            &config,
            Arc::new(Recording(sent, BTreeMap::new())),
            station::Id::parse("N7LEM").unwrap(),
            &offered,
            store,
            cancel.clone()
        ));

        let fbb = station::Id::parse("FBB").unwrap();
        let mail = station::Id::parse("MAIL").unwrap();
        let header = "1      N      4 WX            N7LEM  040324 Storm\r1      !!\r";
        assert_eq!(heard.recv().await.unwrap(), ("2m".into(), fbb, header.as_bytes().to_vec()));
        assert_eq!(
            heard.recv().await.unwrap(),
            ("2m".into(), mail.clone(), b"Mail for: K1ABC\r".to_vec())
        );
        assert_eq!(
            heard.recv().await.unwrap(),
            ("2m".into(), mail, b"Mail for: K1ABC\r".to_vec()),
            "the next beacon repeats who has mail and says nothing of the bulletin already announced"
        );
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    #[ignore]
    async fn a_beacon_goes_out_on_a_port_the_engine_names_after_it_starts() {
        let store = message_store::Handle::open(
            std::path::Path::new(":memory:"),
            &crate::test_util::test_call(),
        )
        .unwrap();
        store
            .create_message(make_header(0, Type::Personal, "N7LEM", "K1ABC", "Hi"), "hello")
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
            Arc::new(Recording(sent, two_meters())),
            station::Id::parse("N7LEM").unwrap(),
            &BTreeMap::new(),
            store,
            cancel.clone(),
        );

        let mail = station::Id::parse("MAIL").unwrap();
        assert_eq!(heard.recv().await.unwrap(), ("2m".into(), mail, b"Mail for: K1ABC\r".to_vec()));
        cancel.cancel();
    }
}
