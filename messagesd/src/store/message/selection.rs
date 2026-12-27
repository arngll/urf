// SPDX-License-Identifier: ISC

use bstr::BString;
use jiff::{SignedDuration, Timestamp};
use messagesd_client::message::{Requester, Scope, SequenceMark};
use rusqlite::ToSql;
use rusqlite::types::{Assign, Null};
use urf::station;
use urf_store::Octets;

use crate::store::message::permission;
use urf_mail::message::sequence::Name;
use urf_mail::message::{self, Selection};

macro_rules! address {
    ($column:expr) => {
        concat!(
            "(",
            $column,
            " GLOB '?*@?*' AND ",
            $column,
            " NOT GLOB '*@*@*' AND ",
            $column,
            " NOT GLOB '*[^!-~]*')"
        )
    };
}

macro_rules! email_dst {
    () => {
        concat!("(", address!("at_bbs"), " OR ", address!("to_call"), ")")
    };
}

macro_rules! to_station {
    () => {
        concat!("(NOT ", email_dst!(), " AND to_call = ?)")
    };
}

macro_rules! from_station {
    () => {
        concat!(
            "(NOT (from_call LIKE 'SMTP:%' AND ",
            address!("substr(from_call, 6)"),
            ") AND from_call = ?)"
        )
    };
}

pub(super) const EMAIL_DST: &str = email_dst!();

const TO_STATION: &str = to_station!();

const FROM_STATION: &str = from_station!();

const AT_STATION: &str = concat!("(NOT ", email_dst!(), " AND at_bbs = ?)");

macro_rules! open {
    () => {
        "killed = 0 AND readable_at IS NOT NULL"
    };
}

pub(super) const OPEN: &str = open!();

pub(super) const HELD: &str = "killed = 0 AND readable_at IS NULL";

const READABLE_BY_ANYONE: &str = "(msg_type = 'B' AND readable_at IS NOT NULL)";

const READABLE_BY_USER: &str = concat!(
    "((msg_type <> 'T' AND ",
    from_station!(),
    ") OR (readable_at IS NOT NULL AND (msg_type = 'B' OR (msg_type = 'P' AND ",
    to_station!(),
    "))))"
);

const READABLE_BY_HANDLER: &str = concat!(
    "(",
    from_station!(),
    " OR (readable_at IS NOT NULL AND (msg_type <> 'P' OR ",
    to_station!(),
    ")))"
);

macro_rules! entries {
    ($open:expr, $first:expr) => {
        concat!(
            "SELECT message_headers.*, places.area, places.number FROM headers AS message_headers \
             JOIN places ON places.rowid = (SELECT place.rowid FROM places AS place \
             WHERE place.msg_id = message_headers.id AND ",
            $open,
            " ORDER BY ",
            $first,
            "place.area = '/' || message_headers.to_call DESC, place.rowid LIMIT 1)"
        )
    };
}

macro_rules! named_first {
    () => {
        "EXISTS (SELECT 1 FROM json_each(?) AS span \
         WHERE place.area = CAST(unhex(json_extract(span.value, '$[0]')) AS TEXT) \
         AND place.number BETWEEN json_extract(span.value, '$[1]') \
         AND json_extract(span.value, '$[2]')) DESC, "
    };
}

pub(super) const ENTRIES: &str = entries!("1", "");

const ENTRIES_NAMED_FIRST: &str = entries!("1", named_first!());

const OPEN_ENTRIES_NAMED_FIRST: &str =
    entries!("(place.area NOT LIKE '/%/%' OR place.area LIKE '/' || ? || '/%')", named_first!());

const MEMBER: &str =
    "(area, id) IN (SELECT area, msg_id FROM sequences WHERE operator = ? AND name = ?)";

const NOT_A_MEMBER: &str =
    "(area, id) NOT IN (SELECT area, msg_id FROM sequences WHERE operator = ? AND name = ?)";

const NAMED: &str = "id IN (SELECT places.msg_id FROM json_each(?) AS span \
     JOIN places ON places.area = CAST(unhex(json_extract(span.value, '$[0]')) AS TEXT) \
     AND places.number BETWEEN json_extract(span.value, '$[1]') \
     AND json_extract(span.value, '$[2]'))";

#[derive(Debug, Clone)]
pub(super) enum Param {
    Null,
    Integer(i64),
    Text(Octets<BString>),
}

impl Param {
    pub fn text(text: impl AsRef<[u8]>) -> Self {
        Self::Text(Octets(text.as_ref().into()))
    }
}

impl ToSql for Param {
    fn to_sql(&self, parameter: Assign) -> rusqlite::Result<()> {
        match self {
            Self::Null => Null.to_sql(parameter),
            Self::Integer(number) => number.to_sql(parameter),
            Self::Text(text) => text.to_sql(parameter),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Filter {
    pub sql: String,
    pub params: Vec<Param>,
}

impl Filter {
    fn new(sql: &str, params: Vec<Param>) -> Self {
        Self { sql: sql.to_owned(), params }
    }

    fn never() -> Self {
        Self::new("0", Vec::new())
    }

    fn joined(a: Self, operator: &str, b: Self) -> Self {
        let sql = format!("({}) {operator} ({})", a.sql, b.sql);
        Self { sql, params: [a.params, b.params].concat() }
    }
}

struct Clause {
    filter: Filter,
    descending: bool,
}

impl Clause {
    fn ascending(filter: Filter) -> Self {
        Self { filter, descending: false }
    }
}

pub(super) fn select(which: &Selection, scope: &Scope, now: Timestamp) -> Filter {
    let listed = listed(which, scope);
    let Clause { filter, descending } = clause(which, scope, now);
    let order = if descending { "DESC" } else { "ASC" };
    let sql =
        format!("{} SELECT * FROM listed WHERE {} ORDER BY id {order}", listed.sql, filter.sql);
    Filter { sql, params: [listed.params, filter.params].concat() }
}

pub(super) fn mark(
    name: &Name,
    which: &Selection,
    mark: SequenceMark,
    scope: &Scope,
    now: Timestamp,
) -> Filter {
    let listed = listed(which, scope);
    let Filter { sql, params } = clause(which, scope, now).filter;
    let mark = match mark {
        SequenceMark::Add => format!(
            "INSERT OR IGNORE INTO sequences (operator, name, area, msg_id) \
             SELECT ?, ?, area, id FROM listed WHERE {sql}"
        ),
        SequenceMark::Delete => format!(
            "DELETE FROM sequences WHERE operator = ? AND name = ? \
             AND (area, msg_id) IN (SELECT area, id FROM listed WHERE {sql})"
        ),
    };
    let sql = format!("{} {mark}", listed.sql);
    Filter { sql, params: [listed.params, owned(name, scope), params].concat() }
}

fn owned(name: &Name, scope: &Scope) -> Vec<Param> {
    sequence_of(scope.requester.callsign(), name)
}

pub(super) fn seen_by(operator: Option<&station::Callsign>) -> Vec<Param> {
    sequence_of(operator, &Name::seen())
}

fn sequence_of(operator: Option<&station::Callsign>, name: &Name) -> Vec<Param> {
    let operator = operator.map_or(Param::Null, |call| Param::text(call.as_str()));
    vec![operator, Param::text(name.as_str())]
}

fn listed(which: &Selection, scope: &Scope) -> Filter {
    let base = base(scope);
    let entries = entries_open_to(&scope.requester);
    let sql = format!("WITH listed AS NOT MATERIALIZED ({} WHERE {})", entries.sql, base.sql);
    let named = vec![json(named(which, scope))];
    Filter { sql, params: [entries.params, named, base.params].concat() }
}

fn entries_open_to(requester: &Requester) -> Filter {
    match requester {
        Requester::Sysop(_) | Requester::Station => Filter::new(ENTRIES_NAMED_FIRST, Vec::new()),
        Requester::User(operator) | Requester::Handler(operator) => {
            Filter::new(OPEN_ENTRIES_NAMED_FIRST, vec![Param::text(operator.as_str())])
        }
        Requester::Anonymous => Filter::new(OPEN_ENTRIES_NAMED_FIRST, vec![Param::Null]),
    }
}

fn named(which: &Selection, scope: &Scope) -> Vec<serde_json::Value> {
    match which {
        Selection::Area(area) => span(area, message::Number::FIRST.get(), u32::MAX, scope),
        Selection::Numbered(areas) => numbered(areas, scope),
        Selection::Listed(entries) => numbered(&message::numbers_of(entries), scope),
        Selection::And(a, b) | Selection::Or(a, b) => [named(a, scope), named(b, scope)].concat(),
        Selection::Last(_, of) | Selection::Reversed(of) => named(of, scope),
        Selection::All
        | Selection::New
        | Selection::Sequence(_)
        | Selection::Mine
        | Selection::Serial(_)
        | Selection::From(_)
        | Selection::To(_)
        | Selection::At(_)
        | Selection::Kind(_)
        | Selection::Status(_)
        | Selection::Bulletins(_)
        | Selection::OlderThan(_)
        | Selection::Since(_)
        | Selection::Not(_) => Vec::new(),
    }
}

fn numbered(areas: &[message::Numbered], scope: &Scope) -> Vec<serde_json::Value> {
    areas
        .iter()
        .flat_map(|message::Numbered { area, spans }| {
            spans.iter().flat_map(|run| span(area, run.first().get(), run.last().get(), scope))
        })
        .collect()
}

fn span(area: &message::Area, first: u32, last: u32, scope: &Scope) -> Vec<serde_json::Value> {
    if permission::may_open(&scope.requester, area) {
        vec![serde_json::json!([hex::encode(area.path()), first, last])]
    } else {
        Vec::new()
    }
}

fn json(spans: Vec<serde_json::Value>) -> Param {
    Param::text(serde_json::Value::from(spans).to_string())
}

pub(super) fn shown_to(requester: &Requester) -> Filter {
    base(&Scope { requester: *requester, killed: false })
}

fn base(scope: &Scope) -> Filter {
    let killed = Filter::new("killed = ?", vec![Param::Integer(scope.killed.into())]);
    Filter::joined(killed, "AND", readable_by(&scope.requester))
}

fn readable_by(requester: &Requester) -> Filter {
    match requester {
        Requester::Sysop(_) | Requester::Station => Filter::new("1", Vec::new()),
        Requester::User(operator) => own_or_open(READABLE_BY_USER, operator),
        Requester::Handler(operator) => own_or_open(READABLE_BY_HANDLER, operator),
        Requester::Anonymous => Filter::new(READABLE_BY_ANYONE, Vec::new()),
    }
}

fn own_or_open(readable: &str, operator: &station::Callsign) -> Filter {
    let operator = Param::text(operator.as_str());
    Filter::new(readable, vec![operator.clone(), operator])
}

fn clause(which: &Selection, scope: &Scope, now: Timestamp) -> Clause {
    match which {
        Selection::And(a, b) => {
            let a = clause(a, scope, now);
            let b = clause(b, scope, now);
            Clause { filter: Filter::joined(a.filter, "AND", b.filter), descending: a.descending }
        }
        Selection::Or(a, b) => Clause::ascending(Filter::joined(
            clause(a, scope, now).filter,
            "OR",
            clause(b, scope, now).filter,
        )),
        Selection::Not(a) => {
            let a = clause(a, scope, now).filter;
            Clause::ascending(Filter { sql: format!("NOT ({})", a.sql), params: a.params })
        }
        Selection::Reversed(a) => {
            let a = clause(a, scope, now);
            Clause { filter: a.filter, descending: !a.descending }
        }
        Selection::Last(n, a) => last(*n, clause(a, scope, now)),
        leaf => Clause::ascending(filter(leaf, scope, now)),
    }
}

fn last(n: usize, of: Clause) -> Clause {
    let Clause { filter: Filter { sql, mut params }, descending } = of;
    let order = if descending { "ASC" } else { "DESC" };
    let sql = format!("id IN (SELECT id FROM listed WHERE {sql} ORDER BY id {order} LIMIT ?)");
    params.push(Param::Integer(urf_store::param_usize(n)));
    Clause { filter: Filter { sql, params }, descending }
}

fn filter(which: &Selection, scope: &Scope, now: Timestamp) -> Filter {
    match which {
        Selection::All => Filter::new("1", Vec::new()),
        Selection::New => Filter::new(NOT_A_MEMBER, owned(&Name::seen(), scope)),
        Selection::Sequence(name) => Filter::new(MEMBER, owned(name, scope)),
        Selection::Numbered(_) | Selection::Area(_) | Selection::Listed(_) => {
            Filter::new(NAMED, vec![json(named(which, scope))])
        }
        Selection::Serial(id) => Filter::new("id = ?", vec![Param::Integer(id.0.into())]),
        Selection::OlderThan(days) => older_than(*days, now),
        Selection::Since(date) => since(*date),
        Selection::Mine
        | Selection::From(_)
        | Selection::To(_)
        | Selection::At(_)
        | Selection::Bulletins(_)
        | Selection::Kind(_)
        | Selection::Status(_) => by_header(which, scope, now),
        Selection::And(..)
        | Selection::Or(..)
        | Selection::Not(_)
        | Selection::Reversed(_)
        | Selection::Last(..) => clause(which, scope, now).filter,
    }
}

fn by_header(which: &Selection, scope: &Scope, now: Timestamp) -> Filter {
    match which {
        Selection::Mine => scope.requester.callsign().map_or_else(Filter::never, |operator| {
            Filter::new(TO_STATION, vec![Param::text(operator.as_str())])
        }),
        Selection::To(call) => Filter::new(TO_STATION, vec![Param::text(call.as_bstr())]),
        Selection::From(call) => Filter::new(FROM_STATION, vec![Param::text(call.as_bstr())]),
        Selection::At(bbs) => Filter::new(AT_STATION, vec![Param::text(bbs.as_bstr())]),
        Selection::Bulletins(None) => Filter::new("msg_type = 'B'", Vec::new()),
        Selection::Bulletins(Some(category)) => Filter::joined(
            Filter::new("msg_type = 'B'", Vec::new()),
            "AND",
            Filter::new(TO_STATION, vec![Param::text(category.as_bstr())]),
        ),
        Selection::Kind(kind) => Filter::new("msg_type = ?", vec![Param::text(kind.to_string())]),
        Selection::Status(status) => Filter::new(status_sql(*status), Vec::new()),
        other => filter(other, scope, now),
    }
}

fn status_sql(status: message::Status) -> &'static str {
    match status {
        message::Status::Killed => "killed = 1",
        message::Status::Held => HELD,
        message::Status::Done => concat!(open!(), " AND done = 1"),
        message::Status::Forwarded => {
            concat!(open!(), " AND done = 0 AND forwarded_at IS NOT NULL")
        }
        message::Status::Read => {
            concat!(open!(), " AND done = 0 AND forwarded_at IS NULL AND read_at IS NOT NULL")
        }
        message::Status::New => {
            concat!(open!(), " AND done = 0 AND forwarded_at IS NULL AND read_at IS NULL")
        }
    }
}

fn older_than(days: u32, now: Timestamp) -> Filter {
    match now.checked_sub(SignedDuration::from_hours(24 * i64::from(days))) {
        Ok(before) => {
            Filter::new("created < ?", vec![Param::text(urf_store::db_timestamp(before))])
        }
        Err(_) => Filter::never(),
    }
}

fn since(date: jiff::civil::Date) -> Filter {
    match date.to_zoned_datetime(jiff::tz::TimeZone::UTC) {
        Ok(midnight) => Filter::new(
            "created >= ?",
            vec![Param::text(urf_store::db_timestamp(midnight.timestamp()))],
        ),
        Err(_) => Filter::never(),
    }
}

#[cfg(test)]
mod laws;
