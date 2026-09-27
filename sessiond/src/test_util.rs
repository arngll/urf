// SPDX-License-Identifier: ISC

//! Shared test utilities for the usrv workspace.
//!
//! Provides common configuration builders and callsign helpers used
//! across crate test suites.  This crate should only ever appear as a
//! `[dev-dependencies]` entry.
//!
//! Each consuming crate builds on these foundations with its own thin
//! wrappers for node creation (`Station::new`, test stores, etc.) that
//! live in crate-local `#[cfg(test)]` modules.

use crate::types::station;

/// Default test callsign.
const TEST_CALL: &str = "N7LEM";

/// Return the default test callsign as a parsed [`station::Id`].
pub(crate) fn test_call() -> station::Id {
    station::Id::parse(TEST_CALL).unwrap()
}

pub(crate) fn who(text: &str) -> station::Callsign {
    station::Callsign::of(text).unwrap()
}

pub(crate) fn password_hash() -> crate::identity::Params {
    crate::identity::Params::new(8, 1, 1, None).unwrap()
}

/// Build a minimal [`station::Config`] with in-memory SQLite databases.
///
/// SQLite stores use `:memory:` for speed and to avoid stray WAL
/// files.  `mail_data_dir` retains its default (`./mail`) but nothing
/// writes there when mail is disabled (the default).  Tests that
/// exercise mail file I/O should set `mail_data_dir` to a
/// `TempDir`-backed path.
pub(crate) fn test_config() -> station::Config {
    let mut sc = station::Config::new(crate::types::config::StationConfig::new(test_call()));
    sc.storage.sqlite_data_dir = ":memory:".into();
    sc
}

/// Build a [`station::Config`] with mail (BBS) enabled.
pub(crate) fn test_config_with_bbs() -> station::Config {
    let mut config = test_config();
    config.services.get_or_insert_with(Default::default).bbs =
        Some(crate::types::config::MailConfig::default());
    config
}

pub(crate) fn station(to: &str, at: &str) -> crate::types::message::Destination {
    crate::types::message::Destination::Station {
        to: to.into(),
        at: crate::types::message::At::new(at),
    }
}

pub(crate) fn header(
    id: u32,
    msg_type: crate::types::message::Type,
    from: &str,
    to: &str,
    subject: &str,
    created: jiff::Timestamp,
) -> crate::types::message::Header {
    let id = crate::types::message::Id(id);
    crate::types::message::Header {
        id,
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        bid: crate::types::message::Bid::assigned(id, &test_call()),
        subject: subject.into(),
        body_length: 0,
        created,
        read_at: None,
        forwarded_at: None,
        attachments: Vec::new(),
        killed: false,
        held: false,
        delivered: false,
    }
}

pub(crate) fn new_message(
    msg_type: crate::types::message::Type,
    from: &str,
    to: &str,
    subject: &str,
    created: jiff::Timestamp,
) -> crate::types::message::New {
    crate::types::message::New {
        msg_type,
        from: from.into(),
        dst: station(to, ""),
        subject: subject.into(),
        created,
        ..Default::default()
    }
}

pub(crate) struct Scripted(
    pub(crate)  tokio::sync::mpsc::Receiver<
        Result<crate::protocol::transport::Received, crate::protocol::transport::Error>,
    >,
);

#[async_trait::async_trait]
impl crate::protocol::transport::Reader for Scripted {
    async fn recv(
        &mut self,
    ) -> Result<crate::protocol::transport::Received, crate::protocol::transport::Error> {
        self.0.recv().await.unwrap_or(Err(crate::protocol::transport::Error::Disconnected))
    }
}

pub(crate) type Script = tokio::sync::mpsc::Sender<
    Result<crate::protocol::transport::Received, crate::protocol::transport::Error>,
>;
