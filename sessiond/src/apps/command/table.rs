// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The command table: one KDL row per verb, which drives that verb's
//! lexing, its typed values, its usage line, its help entry and its
//! short form.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use crate::apps::node::command::HelpEntry;
use crate::types::station;

/// Who is asking: what a row's `needs` is measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Anyone,
    Sysop,
}

/// What a parameter or qualifier takes from the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    Int,
    Word,
    Text,
    Callsign,
    Date,
    MsgList,
}

/// A month and day as the user wrote them, and the year when given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateSpec {
    pub year: Option<i16>,
    pub month: u8,
    pub day: u8,
}

/// A value taken from the line, typed by its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Word(String),
    Text(String),
    Callsign(station::Id),
    Date(DateSpec),
    MsgList(String),
    Flag,
}

/// A positional parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: ValueType,
    pub default: Option<String>,
    pub repeats: bool,
}

/// A `/qualifier`, with its own least truncation; one with no type
/// is a flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qual {
    pub name: String,
    pub least: usize,
    pub ty: Option<ValueType>,
    pub default: Option<String>,
}

/// One row: a verb, what it takes, and who may use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verb {
    pub name: String,
    pub least: usize,
    pub category: String,
    pub help: String,
    pub params: Vec<Param>,
    pub quals: Vec<Qual>,
    pub needs: Who,
}

/// The rows of one parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    verbs: Vec<Verb>,
}

/// A line resolved against its row: the verb and its typed values,
/// defaults filled in, qualifiers by their full names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation<'t> {
    pub verb: &'t Verb,
    pub params: Vec<Value>,
    pub quals: BTreeMap<String, Value>,
}

/// Why a table is not a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Kdl(String),
    Row(String),
}

/// What the user is shown for a line that resolves to nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diagnostic {
    Unknown(String),
    Usage(String),
    BadValue { verb: String, place: String, expected: &'static str, got: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kdl(e) => write!(f, "not a command table: {e}"),
            Self::Row(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for Error {}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(f, "*** Unknown command: {word}"),
            Self::Usage(usage) => write!(f, "*** Usage: {usage}"),
            Self::BadValue { verb, place, expected, got } => {
                write!(f, "*** {verb}: {place} takes {expected}, not \"{got}\"")
            }
        }
    }
}

impl Verb {
    /// Whether `word` is this verb by its truncation rule.
    pub fn answers_to(&self, word: &str) -> bool {
        let _ = word;
        todo!()
    }

    /// The name with what may be left off bracketed: `L[IST]`.
    pub fn short(&self) -> String {
        todo!()
    }

    /// The usage line: the short name, then each parameter and
    /// qualifier as it is written.
    pub fn usage(&self) -> String {
        todo!()
    }
}

impl Table {
    /// The rows in `kdl`, checked: one `*` in a name, no two verbs
    /// answering to one word, a repeating parameter last.
    pub fn parse(kdl: &str) -> Result<Self, Error> {
        let _ = kdl;
        todo!()
    }

    pub fn verbs(&self) -> &[Verb] {
        &self.verbs
    }

    /// `line` against the rows `who` may use.
    pub fn resolve(&self, line: &str, who: Who) -> Result<Invocation<'_>, Diagnostic> {
        let _ = (line, who);
        todo!()
    }

    /// The help entries for the verbs `who` may use.
    pub fn help(&self, who: Who) -> Vec<HelpEntry> {
        let _ = who;
        todo!()
    }
}

#[allow(dead_code)]
fn cow(s: &str) -> Cow<'static, str> {
    Cow::Owned(s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIL: &str = r#"
verb "l*ist" category="Mail" help="List messages" {
    param "range" type="msglist" default="[new]"
    qual "si*nce" type="date"
    qual "fr*om" type="callsign"
    qual "mi*ne"
    qual "pa*ge" type="int" default=1500
}
verb "r*ead" category="Mail" help="Read messages" {
    param "range" type="msglist"
}
verb "k*ill" category="Mail" help="Kill messages" needs="sysop" {
    param "range" type="msglist" repeats=#true
}
verb "s*end" category="Mail" help="Send a message" {
    param "to" type="callsign"
    param "subject" type="text"
}
"#;

    fn mail() -> Table {
        Table::parse(MAIL).unwrap()
    }

    fn call(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    #[ignore]
    fn a_table_is_rows_with_declared_truncations() {
        let t = mail();
        let list = &t.verbs()[0];
        assert_eq!((list.name.as_str(), list.least), ("LIST", 1));
        assert_eq!(list.short(), "L[IST]");
        assert_eq!(list.params.len(), 1);
        assert_eq!(
            list.quals.iter().map(|q| (q.name.as_str(), q.least)).collect::<Vec<_>>(),
            [("SINCE", 2), ("FROM", 2), ("MINE", 2), ("PAGE", 2)]
        );
        assert_eq!(t.verbs()[2].needs, Who::Sysop);
        assert_eq!(
            list.usage(),
            "L[IST] [range] [/SI[NCE]=date] [/FR[OM]=callsign] [/MI[NE]] [/PA[GE]=int]"
        );
        assert_eq!(t.verbs()[1].usage(), "R[EAD] range");
        assert_eq!(t.verbs()[2].usage(), "K[ILL] range...");
        assert_eq!(t.verbs()[3].usage(), "S[END] to subject");
    }

    #[test]
    #[ignore]
    fn a_verb_answers_to_its_truncations_and_nothing_else() {
        let t = mail();
        for word in ["l", "LI", "lis", "List"] {
            assert_eq!(t.resolve(word, Who::Anyone).unwrap().verb.name, "LIST", "{word}");
        }
        assert_eq!(
            t.resolve("lisx", Who::Anyone).unwrap_err().to_string(),
            "*** Unknown command: lisx"
        );
        assert_eq!(
            t.resolve("lists 1", Who::Anyone).unwrap_err().to_string(),
            "*** Unknown command: lists"
        );
    }

    #[test]
    #[ignore]
    fn parameters_and_qualifiers_are_typed_and_defaulted() {
        let t = mail();
        let full = t.resolve("l 42 /si=0901 /fr=k1abc /mi /pa=500", Who::Anyone).unwrap();
        assert_eq!(full.params, vec![Value::MsgList("42".into())]);
        assert_eq!(
            full.quals,
            BTreeMap::from([
                ("SINCE".to_string(), Value::Date(DateSpec { year: None, month: 9, day: 1 })),
                ("FROM".to_string(), Value::Callsign(call("K1ABC"))),
                ("MINE".to_string(), Value::Flag),
                ("PAGE".to_string(), Value::Int(500)),
            ])
        );
        let bare = t.resolve("l", Who::Anyone).unwrap();
        assert_eq!(bare.params, vec![Value::MsgList("[new]".into())]);
        assert_eq!(bare.quals, BTreeMap::from([("PAGE".to_string(), Value::Int(1500))]));
        let dated = t.resolve("l /since=20260901", Who::Anyone).unwrap();
        assert_eq!(
            dated.quals["SINCE"],
            Value::Date(DateSpec { year: Some(2026), month: 9, day: 1 })
        );
        let many = t.resolve("k 1 2 3", Who::Sysop).unwrap();
        assert_eq!(
            many.params,
            vec![
                Value::MsgList("1".into()),
                Value::MsgList("2".into()),
                Value::MsgList("3".into())
            ]
        );
    }

    #[test]
    #[ignore]
    fn a_text_parameter_takes_the_rest_of_the_line() {
        let t = mail();
        let sent = t.resolve("s k1abc hello / world [x]  ", Who::Anyone).unwrap();
        assert_eq!(
            sent.params,
            vec![Value::Callsign(call("K1ABC")), Value::Text("hello / world [x]".into())]
        );
    }

    #[test]
    #[ignore]
    fn a_line_that_does_not_fit_its_row_shows_the_usage() {
        let t = mail();
        let usage =
            "*** Usage: L[IST] [range] [/SI[NCE]=date] [/FR[OM]=callsign] [/MI[NE]] [/PA[GE]=int]";
        assert_eq!(t.resolve("l /sx=1", Who::Anyone).unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l 1 2", Who::Anyone).unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l /mine=yes", Who::Anyone).unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l /s=0901", Who::Anyone).unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("r", Who::Anyone).unwrap_err().to_string(), "*** Usage: R[EAD] range");
        assert_eq!(
            t.resolve("l /pa=lots", Who::Anyone).unwrap_err().to_string(),
            "*** LIST: /PAGE takes an integer, not \"lots\""
        );
        assert_eq!(
            t.resolve("l /fr=not-a-call", Who::Anyone).unwrap_err().to_string(),
            "*** LIST: /FROM takes a callsign, not \"not-a-call\""
        );
        assert_eq!(
            t.resolve("l /si=0931", Who::Anyone).unwrap_err().to_string(),
            "*** LIST: /SINCE takes a date, MMDD or YYYYMMDD, not \"0931\""
        );
        assert_eq!(
            t.resolve("s nocall x", Who::Anyone).unwrap_err().to_string(),
            "*** SEND: to takes a callsign, not \"nocall\""
        );
    }

    #[test]
    #[ignore]
    fn a_sysop_verb_is_unknown_to_anyone_else() {
        let t = mail();
        assert_eq!(
            t.resolve("k 1", Who::Anyone).unwrap_err().to_string(),
            "*** Unknown command: k"
        );
        assert_eq!(t.resolve("k 1", Who::Sysop).unwrap().verb.name, "KILL");
    }

    #[test]
    #[ignore]
    fn help_is_the_rows_the_caller_may_use() {
        let t = mail();
        let names = |who| {
            t.help(who)
                .iter()
                .map(|e| format!("{} {} {}", e.category, e.command, e.description))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(Who::Anyone),
            [
                "Mail L[IST] List messages",
                "Mail R[EAD] Read messages",
                "Mail S[END] Send a message"
            ]
        );
        assert_eq!(names(Who::Sysop).len(), 4);
    }

    #[test]
    #[ignore]
    fn a_table_that_does_not_hold_together_is_refused() {
        let ambiguous = "verb \"l*ist\" category=\"Mail\" help=\"a\"\nverb \"l*oad\" category=\"Mail\" help=\"b\"\n";
        assert_eq!(
            Table::parse(ambiguous).unwrap_err().to_string(),
            "verbs LIST and LOAD both answer to L"
        );
        assert_eq!(
            Table::parse("verb \"list\" category=\"Mail\" help=\"a\"").unwrap_err().to_string(),
            "verb \"list\" needs a * at its least truncation"
        );
        assert_eq!(
            Table::parse(
                "verb \"l*ist\" category=\"Mail\" help=\"a\" { param \"a\" type=\"int\" repeats=#true; param \"b\" type=\"int\" }"
            )
            .unwrap_err()
            .to_string(),
            "verb LIST: a repeating parameter must be last"
        );
        assert_eq!(
            Table::parse(
                "verb \"l*ist\" category=\"Mail\" help=\"a\" { param \"a\" type=\"blob\" }"
            )
            .unwrap_err()
            .to_string(),
            "verb LIST: parameter a has no type \"blob\""
        );
    }
}
