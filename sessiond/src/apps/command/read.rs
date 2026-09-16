// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Read: a line to an AST, and nothing else.  The first word names a
//! row; the row says what each word is, which word is a `text`
//! parameter taken raw, and what type a nested `[call]` must give.
//! A literal `[` is written in double quotes.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::collections::BTreeMap;

use super::table::{Diagnostic, Value, Verb};

/// Where a row is looked up by the word that names it: one table, or
/// every table on a stack.
pub trait Rows {
    fn row(&self, word: &str) -> Option<Verb>;
}

/// A call as read: the row it names, its positional values and its
/// qualifiers, each a value the row already typed or a nested call
/// whose value is for Eval to get.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub verb: Verb,
    pub params: Vec<Arg>,
    pub quals: BTreeMap<String, Arg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Value(Value),
    Call(Box<Call>),
}

/// `line` as a call, its nested calls read the same way.
pub fn read(line: &str, rows: &dyn Rows) -> Result<Call, Diagnostic> {
    let _ = (line, rows);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::table::{DateSpec, Table};
    use crate::types::station;

    const ROWS: &str = r#"
verb "l*ist" category="Mail" help="List" returns="msglist" {
    param "range" type="msglist" default="[new]"
    qual "fr*om" type="callsign"
    qual "si*nce" type="date"
}
verb "n*ew" category="Mail" help="New" returns="msglist"
verb "m*e" category="Info" help="Me" returns="callsign"
verb "v*ersion" category="Info" help="Version" returns="word"
verb "s*end" category="Mail" help="Send" {
    param "to" type="callsign"
    param "subject" type="text"
}
verb "b*ye" category="Session" help="Bye"
"#;

    fn rows() -> Table {
        Table::parse(ROWS).unwrap()
    }

    fn call(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn word(s: &str) -> Arg {
        Arg::Value(Value::Word(s.into()))
    }

    #[test]
    #[ignore]
    fn a_nested_call_is_read_as_a_call_and_a_literal_as_its_value() {
        let t = rows();
        let read = read("list [new] /from=[me] /since=0901", &t).unwrap();
        assert_eq!(read.verb.name, "LIST");
        let Arg::Call(range) = &read.params[0] else { panic!("a call") };
        assert_eq!((range.verb.name.as_str(), range.params.len()), ("NEW", 0));
        let Arg::Call(from) = &read.quals["FROM"] else { panic!("a call") };
        assert_eq!(from.verb.name, "ME");
        assert_eq!(
            read.quals["SINCE"],
            Arg::Value(Value::Date(DateSpec { year: None, month: 9, day: 1 }))
        );
    }

    #[test]
    #[ignore]
    fn a_default_is_read_like_anything_typed_and_may_be_a_call() {
        let t = rows();
        let read = read("list", &t).unwrap();
        let Arg::Call(range) = &read.params[0] else { panic!("the default is a call") };
        assert_eq!(range.verb.name, "NEW");
        assert!(read.quals.is_empty());
    }

    #[test]
    #[ignore]
    fn text_is_raw_to_the_end_of_its_call_and_quotes_hold_a_bracket() {
        let t = rows();
        let sent = read("send k1abc hi [me] there ", &t).unwrap();
        assert_eq!(
            sent.params,
            vec![
                Arg::Value(Value::Callsign(call("K1ABC"))),
                Arg::Value(Value::Text("hi [me] there".into()))
            ]
        );
        let quoted = read("list \"[1]\" /from=\"k1abc\"", &t).unwrap();
        assert_eq!(quoted.params[0], Arg::Value(Value::MsgList("[1]".into())));
        assert_eq!(quoted.quals["FROM"], Arg::Value(Value::Callsign(call("K1ABC"))));
        assert_eq!(
            read("list 42", &t).unwrap().params[0],
            Arg::Value(Value::MsgList("42".into())),
            "an int is the one-message list"
        );
        let _ = word;
    }

    #[test]
    #[ignore]
    fn what_a_call_gives_must_be_what_its_place_takes() {
        let t = rows();
        assert_eq!(
            read("list [version]", &t).unwrap_err().to_string(),
            "*** LIST: range takes a message list, not \"[version]\""
        );
        assert_eq!(
            read("list /from=[list]", &t).unwrap_err().to_string(),
            "*** LIST: /FROM takes a callsign, not \"[list]\""
        );
        assert_eq!(
            read("list [bye]", &t).unwrap_err().to_string(),
            "*** LIST: range takes a message list, not \"[bye]\""
        );
        assert_eq!(read("list [zz]", &t).unwrap_err().to_string(), "*** Unknown command: zz");
        assert_eq!(read("list [me x]", &t).unwrap_err().to_string(), "*** Usage: M[E]");
        assert_eq!(read("list [new", &t).unwrap_err().to_string(), "*** LIST: a [ without its ]");
        assert_eq!(read("list \"x", &t).unwrap_err().to_string(), "*** LIST: a \" without its \"");
    }
}
