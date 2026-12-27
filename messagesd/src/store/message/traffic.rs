// SPDX-License-Identifier: ISC

use bstr::{BStr, BString};
use jiff::Timestamp;
use messagesd_client::Refusal;
use messagesd_client::message::{Reference, Requester};
use messagesd_client::traffic::{Act, Disposition, Line, Period, Radiogram, Report, Step};
use rusqlite::{Row, Transaction, params};
use urf::station::Callsign;
use urf_mail::message::{self, Type};
use urf_store::actor::Reader;
use urf_store::error::{StoreError, corrupt};
use urf_store::{Octets, parse_db_timestamp};

use super::handle::filing::place_by_header;
use super::handle::{Handle, entries, readable};
use super::selection::{EMAIL_DST, ENTRIES};
use crate::store::Error;
use crate::traffic::{self, Arrival, Handler, Standing, State};

const WAITING: &str = "msg_type = 'T' AND killed = 0 AND readable_at IS NOT NULL AND done = 0 \
     AND routed_at IS NOT NULL \
     AND NOT EXISTS (SELECT 1 FROM send_queue WHERE send_queue.msg_id = message_headers.id) \
     AND (forwarded_at IS NULL OR forwarded_at < (SELECT MAX(at) FROM traffic_steps \
     WHERE traffic_steps.msg_id = message_headers.id AND act = 'tagged'))";

impl Handle {
    pub fn record(
        &self,
        which: &Reference,
        act: Act,
        requester: Requester,
        now: Timestamp,
    ) -> Result<(), Error> {
        let handler = handler(requester)?;
        let which = which.clone();
        self.db.write(move |tx| {
            let conn = Reader::of(tx);
            let header = readable(&conn, &which, &requester)?;
            let on = Standing {
                radiogram: header.msg_type == Type::Traffic,
                waiting: is_waiting(&conn, header.id)?,
                state: State::after(&steps_of(&conn, header.id)?),
            };
            traffic::permit(&handler, &act, &on)
                .map_err(|why| Refusal::Radiogram { id: header.id, why })?;
            let step = Step { at: now, handler: handler.callsign, act };
            Ok(do_record(tx, &header, &step)?)
        })
    }

    pub fn waiting(&self) -> Result<Vec<Radiogram>, StoreError> {
        self.db.read(|conn| conn.snapshot(do_waiting))
    }

    pub fn steps(&self, which: &Reference, requester: Requester) -> Result<Vec<Step>, Error> {
        let which = which.clone();
        self.db.read(move |conn| {
            conn.snapshot(|conn| {
                let header = readable(conn, &which, &requester)?;
                handler(requester)?;
                Ok(steps_of(conn, header.id)?)
            })
        })
    }

    pub fn report(&self, period: Period) -> Result<Report, StoreError> {
        self.db.read(move |conn| {
            conn.snapshot(|conn| {
                Ok(traffic::report(
                    &do_waiting(conn)?,
                    &arrivals(conn)?,
                    &every_step(conn)?,
                    period,
                ))
            })
        })
    }
}

fn handler(requester: Requester) -> Result<Handler, Refusal> {
    match requester {
        Requester::Handler(callsign) => Ok(Handler { callsign, sysop: false }),
        Requester::Sysop(callsign) => Ok(Handler { callsign, sysop: true }),
        Requester::User(_) | Requester::Anonymous | Requester::Station => Err(Refusal::NotAHandler),
    }
}

fn is_waiting(conn: &Reader<'_>, id: message::Id) -> Result<bool, StoreError> {
    let sql = format!(
        "SELECT 1 FROM headers AS message_headers WHERE id = ?1 \
         AND {WAITING} AND NOT {EMAIL_DST}"
    );
    Ok(conn.prepare_cached(&sql)?.exists(params![id.0])?)
}

fn do_waiting(conn: &Reader<'_>) -> Result<Vec<Radiogram>, StoreError> {
    let sql = format!("{ENTRIES} WHERE {WAITING} AND NOT {EMAIL_DST} ORDER BY created, id");
    entries(conn, &sql, [])?
        .into_iter()
        .map(|entry| {
            let State { claim, last, .. } = State::after(&steps_of(conn, entry.header.id)?);
            Ok(Radiogram { entry, claim, last })
        })
        .collect()
}

pub(super) fn is_claimed(conn: &Reader<'_>, id: message::Id) -> Result<bool, StoreError> {
    Ok(State::after(&steps_of(conn, id)?).claim.is_some())
}

fn steps_of(conn: &Reader<'_>, id: message::Id) -> Result<Vec<Step>, StoreError> {
    let mut stmt =
        conn.prepare_cached("SELECT * FROM traffic_steps WHERE msg_id = ?1 ORDER BY seq")?;
    let steps = stmt.query_map(params![id.0], row_to_step)?;
    Ok(steps.collect::<Result<_, _>>()?)
}

fn every_step(conn: &Reader<'_>) -> Result<Vec<(message::Id, Step)>, StoreError> {
    let mut stmt = conn.prepare_cached("SELECT * FROM traffic_steps ORDER BY seq")?;
    let steps =
        stmt.query_map([], |row| Ok((message::Id(row.get("msg_id")?), row_to_step(row)?)))?;
    Ok(steps.collect::<Result<_, _>>()?)
}

fn arrivals(conn: &Reader<'_>) -> Result<Vec<Arrival>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT created, forwarded_at FROM message_headers WHERE msg_type = 'T' \
         UNION ALL SELECT created, forwarded_at FROM past_radiograms",
    )?;
    let arrivals = stmt.query_map([], |row| {
        let forwarded_at: Option<String> = row.get("forwarded_at")?;
        Ok(Arrival {
            created: parse_db_timestamp(&row.get::<_, String>("created")?)?,
            forwarded_at: forwarded_at.as_deref().map(parse_db_timestamp).transpose()?,
        })
    })?;
    Ok(arrivals.collect::<Result<_, _>>()?)
}

fn row_to_step(row: &Row<'_>) -> rusqlite::Result<Step> {
    let handler: String = row.get("handler")?;
    Ok(Step {
        at: parse_db_timestamp(&row.get::<_, String>("at")?)?,
        handler: handler
            .parse::<Callsign>()
            .map_err(|_| corrupt(format!("a step by {handler:?}, which is not a callsign")))?,
        act: read_act(
            &row.get::<_, String>("act")?,
            row.get::<_, Option<Octets<BString>>>("line")?.map(|Octets(line)| line),
        )?,
    })
}

fn read_act(act: &str, line: Option<BString>) -> rusqlite::Result<Act> {
    Ok(match (act, line) {
        ("tagged", None) => Act::Tagged,
        ("untagged", None) => Act::Untagged,
        ("claimed", None) => Act::Claimed,
        ("unclaimed", None) => Act::Unclaimed,
        ("done", None) => Act::Done,
        (kind, line) => {
            let malformed = || corrupt(format!("a step {kind:?} with the line {line:?}"));
            Act::Disposed(Disposition {
                kind: kind.parse().map_err(|_| malformed())?,
                line: line
                    .as_deref()
                    .and_then(|line| Line::parse(line).ok())
                    .ok_or_else(malformed)?,
            })
        }
    })
}

fn written(act: &Act) -> (String, Option<Octets<&BStr>>) {
    match act {
        Act::Tagged => ("tagged".to_owned(), None),
        Act::Untagged => ("untagged".to_owned(), None),
        Act::Claimed => ("claimed".to_owned(), None),
        Act::Unclaimed => ("unclaimed".to_owned(), None),
        Act::Done => ("done".to_owned(), None),
        Act::Disposed(Disposition { kind, line }) => {
            (kind.to_string(), Some(Octets(line.as_bstr())))
        }
    }
}

fn do_record(
    tx: &Transaction<'_>,
    header: &message::Header,
    step: &Step,
) -> Result<(), StoreError> {
    let (act, line) = written(&step.act);
    tx.prepare_cached(
        "INSERT INTO traffic_steps (msg_id, at, handler, act, line, was) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        header.id.0,
        urf_store::db_timestamp(step.at),
        step.handler.as_str(),
        act,
        line,
        header.msg_type.to_string(),
    ])?;
    match step.act {
        Act::Tagged => {
            tx.prepare_cached("UPDATE message_headers SET msg_type = 'T' WHERE id = ?1")?
                .execute(params![header.id.0])?;
            place_by_header(tx, header)?;
        }
        Act::Untagged => {
            tx.prepare_cached(
                "UPDATE message_headers SET msg_type = COALESCE((SELECT was FROM traffic_steps \
                 WHERE msg_id = ?1 AND act = 'tagged' ORDER BY seq DESC LIMIT 1), 'P') \
                 WHERE id = ?1",
            )?
            .execute(params![header.id.0])?;
        }
        Act::Claimed | Act::Unclaimed | Act::Disposed(_) | Act::Done => {}
    }
    Ok(())
}

pub(super) fn keep_killed(tx: &Transaction<'_>) -> Result<(), StoreError> {
    tx.prepare_cached(
        "INSERT INTO past_radiograms (msg_id, created, forwarded_at) \
         SELECT id, created, forwarded_at FROM message_headers \
         WHERE killed = 1 AND msg_type = 'T'",
    )?
    .execute([])?;
    Ok(())
}

#[cfg(any(test, feature = "test-util"))]
impl Handle {
    pub fn mark_done(&self, id: message::Id) -> Result<(), Error> {
        let handler = *self.bbs.operator();
        self.db.write(move |tx| {
            let header = super::handle::found(&Reader::of(tx), &id.into(), &Requester::Station)?;
            let step = Step { at: Timestamp::UNIX_EPOCH, handler, act: Act::Done };
            Ok(do_record(tx, &header, &step)?)
        })
    }
}
