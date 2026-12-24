// SPDX-License-Identifier: ISC

use jiff::{SignedDuration, Timestamp};
use messagesd_client::message::{Scope, SequenceMark};
use rusqlite::types::Value;

use urf::types::message::sequence::Name;
use urf::types::message::{self, Selection};

macro_rules! address {
    ($column:expr) => {
        concat!(
            "(",
            $column,
            " GLOB '?*@?*' AND ",
            $column,
            " NOT GLOB '*@*@*' AND ",
            $column,
            " NOT GLOB '*[\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}]*')"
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
        concat!("(NOT ", email_dst!(), " AND to_call = ? COLLATE NOCASE)")
    };
}

macro_rules! from_station {
    () => {
        concat!(
            "(NOT (from_call LIKE 'SMTP:%' AND ",
            address!("substr(from_call, 6)"),
            ") AND from_call = ? COLLATE NOCASE)"
        )
    };
}

pub(super) const EMAIL_DST: &str = email_dst!();

const TO_STATION: &str = to_station!();

const FROM_STATION: &str = from_station!();

const AT_STATION: &str = concat!("(NOT ", email_dst!(), " AND at_bbs = ? COLLATE NOCASE)");

const READABLE: &str = concat!("(msg_type = 'B' OR ", from_station!(), " OR ", to_station!(), ")");

const MEMBER: &str = "id IN (SELECT msg_id FROM sequences WHERE operator = ? AND name = ?)";

const NOT_A_MEMBER: &str =
    "id NOT IN (SELECT msg_id FROM sequences WHERE operator = ? AND name = ?)";

const IN_AREA: &str = "area = ?";

const NUMBERED: &str = "id IN (SELECT named.id FROM json_each(?) AS span \
     JOIN message_headers AS named ON named.area = json_extract(span.value, '$[0]') \
     AND named.number BETWEEN json_extract(span.value, '$[1]') \
     AND json_extract(span.value, '$[2]'))";

#[derive(Debug, Clone)]
pub(super) struct Filter {
    pub sql: String,
    pub params: Vec<Value>,
}

impl Filter {
    fn new(sql: &str, params: Vec<Value>) -> Self {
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

pub(super) fn select(which: &Selection, scope: &Scope) -> Filter {
    let Clause { filter, descending } = admitted(which, scope);
    let order = if descending { "DESC" } else { "ASC" };
    let sql = format!("SELECT * FROM message_headers WHERE {} ORDER BY id {order}", filter.sql);
    Filter { sql, params: filter.params }
}

pub(super) fn mark(name: &Name, which: &Selection, mark: SequenceMark, scope: &Scope) -> Filter {
    let Filter { sql, params } = admitted(which, scope).filter;
    let sql = match mark {
        SequenceMark::Add => format!(
            "INSERT OR IGNORE INTO sequences (operator, name, area, msg_id) \
             SELECT ?, ?, area, id FROM message_headers WHERE {sql}"
        ),
        SequenceMark::Delete => format!(
            "DELETE FROM sequences WHERE operator = ? AND name = ? \
             AND msg_id IN (SELECT id FROM message_headers WHERE {sql})"
        ),
    };
    Filter { sql, params: [owned(name, scope), params].concat() }
}

fn owned(name: &Name, scope: &Scope) -> Vec<Value> {
    vec![text(scope.operator.as_str()), text(name.as_str())]
}

fn admitted(which: &Selection, scope: &Scope) -> Clause {
    let base = base(scope);
    let Clause { filter, descending } = clause(which, scope, &base);
    Clause { filter: Filter::joined(base, "AND", filter), descending }
}

fn base(scope: &Scope) -> Filter {
    let killed = Filter::new("killed = ?", vec![Value::from(scope.killed)]);
    if scope.sysop {
        return killed;
    }
    let operator = text(scope.operator.as_str());
    Filter::joined(killed, "AND", Filter::new(READABLE, vec![operator.clone(), operator]))
}

fn clause(which: &Selection, scope: &Scope, base: &Filter) -> Clause {
    match which {
        Selection::And(a, b) => {
            let a = clause(a, scope, base);
            let b = clause(b, scope, base);
            Clause { filter: Filter::joined(a.filter, "AND", b.filter), descending: a.descending }
        }
        Selection::Or(a, b) => Clause::ascending(Filter::joined(
            clause(a, scope, base).filter,
            "OR",
            clause(b, scope, base).filter,
        )),
        Selection::Not(a) => {
            let a = clause(a, scope, base).filter;
            Clause::ascending(Filter { sql: format!("NOT ({})", a.sql), params: a.params })
        }
        Selection::Reversed(a) => {
            let a = clause(a, scope, base);
            Clause { filter: a.filter, descending: !a.descending }
        }
        Selection::Last(n, a) => last(*n, &clause(a, scope, base), base),
        leaf => Clause::ascending(filter(leaf, scope, base)),
    }
}

fn last(n: usize, of: &Clause, base: &Filter) -> Clause {
    let order = if of.descending { "ASC" } else { "DESC" };
    let sql = format!(
        "id IN (SELECT id FROM message_headers WHERE {} AND ({}) ORDER BY id {order} LIMIT ?)",
        base.sql, of.filter.sql
    );
    let limit = Value::from(urf::store::param_usize(n));
    let params = [base.params.clone(), of.filter.params.clone(), vec![limit]].concat();
    Clause { filter: Filter { sql, params }, descending: of.descending }
}

fn filter(which: &Selection, scope: &Scope, base: &Filter) -> Filter {
    match which {
        Selection::All => Filter::new("1", Vec::new()),
        Selection::New => Filter::new(NOT_A_MEMBER, owned(&Name::seen(), scope)),
        Selection::Sequence(name) => Filter::new(MEMBER, owned(name, scope)),
        Selection::Numbered(areas) => numbered(areas),
        Selection::Area(area) => Filter::new(IN_AREA, vec![text(&area.to_string())]),
        Selection::Listed(headers) => numbered(&message::numbers_of(headers)),
        Selection::OlderThan(days) => older_than(*days, scope.now),
        Selection::Since(date) => since(*date),
        Selection::Mine
        | Selection::From(_)
        | Selection::To(_)
        | Selection::At(_)
        | Selection::Bulletins(_)
        | Selection::Kind(_)
        | Selection::Status(_) => by_header(which, scope, base),
        Selection::And(..)
        | Selection::Or(..)
        | Selection::Not(_)
        | Selection::Reversed(_)
        | Selection::Last(..) => clause(which, scope, base).filter,
    }
}

fn by_header(which: &Selection, scope: &Scope, base: &Filter) -> Filter {
    match which {
        Selection::Mine => Filter::new(TO_STATION, vec![text(scope.operator.as_str())]),
        Selection::To(call) => Filter::new(TO_STATION, vec![text(call)]),
        Selection::From(call) => Filter::new(FROM_STATION, vec![text(call)]),
        Selection::At(bbs) => Filter::new(AT_STATION, vec![text(bbs)]),
        Selection::Bulletins(None) => Filter::new("msg_type = 'B'", Vec::new()),
        Selection::Bulletins(Some(category)) => Filter::joined(
            Filter::new("msg_type = 'B'", Vec::new()),
            "AND",
            Filter::new(TO_STATION, vec![text(category)]),
        ),
        Selection::Kind(kind) => Filter::new("msg_type = ?", vec![text(&kind.to_string())]),
        Selection::Status(status) => Filter::new(status_sql(*status), Vec::new()),
        other => filter(other, scope, base),
    }
}

fn status_sql(status: message::Status) -> &'static str {
    match status {
        message::Status::Killed => "killed = 1",
        message::Status::Held => "killed = 0 AND held = 1",
        message::Status::Delivered => "killed = 0 AND held = 0 AND delivered = 1",
        message::Status::Forwarded => {
            "killed = 0 AND held = 0 AND delivered = 0 AND forwarded_at IS NOT NULL"
        }
        message::Status::Read => {
            "killed = 0 AND held = 0 AND delivered = 0 AND forwarded_at IS NULL \
             AND read_at IS NOT NULL"
        }
        message::Status::New => {
            "killed = 0 AND held = 0 AND delivered = 0 AND forwarded_at IS NULL AND read_at IS NULL"
        }
    }
}

fn numbered(areas: &[message::Numbered]) -> Filter {
    let spans: serde_json::Value = areas
        .iter()
        .flat_map(|message::Numbered { area, spans }| {
            let area = area.to_string();
            spans
                .iter()
                .map(move |span| serde_json::json!([area, span.first().get(), span.last().get()]))
        })
        .collect();
    Filter::new(NUMBERED, vec![text(&spans.to_string())])
}

fn older_than(days: u32, now: Timestamp) -> Filter {
    match now.checked_sub(SignedDuration::from_hours(24 * i64::from(days))) {
        Ok(before) => Filter::new("created < ?", vec![text(&urf::store::db_timestamp(before))]),
        Err(_) => Filter::never(),
    }
}

fn since(date: jiff::civil::Date) -> Filter {
    match date.to_zoned_datetime(jiff::tz::TimeZone::UTC) {
        Ok(midnight) => {
            Filter::new("created >= ?", vec![text(&urf::store::db_timestamp(midnight.timestamp()))])
        }
        Err(_) => Filter::never(),
    }
}

fn text(word: &str) -> Value {
    Value::Text(word.to_owned())
}

#[cfg(test)]
mod laws;
