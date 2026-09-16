// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Read: a line to an AST, and nothing else.  The first word names a
//! row; the row says what each word is, which word is a `text`
//! parameter taken raw, and what type a nested `[call]` must give.
//! A literal `[` is written in double quotes.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::collections::BTreeMap;

use super::definitions::{Command, Diagnostic, Value, ValueType};

/// Where a row is looked up by the word that names it: one table, or
/// every table on a stack.
pub trait Defined {
    fn command(&self, word: &str) -> Option<Command>;
}

/// A call as read: the row it names, its positional values and its
/// qualifiers, each a value the row already typed or a nested call
/// whose value is for Eval to get.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub verb: Command,
    pub params: Vec<Arg>,
    pub quals: BTreeMap<String, Arg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Value(Value),
    Call(Box<Call>),
}

/// `line` as a call, its nested calls read the same way.
pub fn read(line: &str, rows: &dyn Defined) -> Result<Call, Diagnostic> {
    let mut at = 0;
    let call = read_call(line, &mut at, rows, false)?;
    Ok(call)
}

/// One piece of a call, as it was typed.
enum Piece {
    Word(String),
    Quoted(String),
    Call(Call),
}

/// What comes after `at`: the next piece, or nothing before the call
/// ends.  A call ends at the end of the line, or at the `]` that
/// closes it when it is nested.
fn piece(
    src: &str,
    at: &mut usize,
    rows: &dyn Defined,
    nested: bool,
    verb: &str,
) -> Result<Option<Piece>, Diagnostic> {
    skip_blank(src, at);
    let rest = &src[*at..];
    let Some(first) = rest.chars().next() else {
        return if nested { Err(malformed(verb, "a [ without its ]")) } else { Ok(None) };
    };
    match first {
        ']' if nested => {
            *at += 1;
            Ok(None)
        }
        '[' => {
            *at += 1;
            let call = read_call(src, at, rows, true).map_err(|e| match e {
                Diagnostic::Malformed { what, .. } if what == "a [ without its ]" => {
                    malformed(verb, &what)
                }
                other => other,
            })?;
            Ok(Some(Piece::Call(call)))
        }
        '"' => {
            let body = &rest[1..];
            let Some(end) = body.find('"') else {
                return Err(malformed(verb, "a \" without its \""));
            };
            *at += 1 + end + 1;
            Ok(Some(Piece::Quoted(body[..end].to_owned())))
        }
        _ => {
            let end = rest
                .char_indices()
                .find(|&(i, c)| {
                    c.is_whitespace() || (nested && c == ']') || (i > 0 && (c == '[' || c == '"'))
                })
                .map_or(rest.len(), |(i, _)| i);
            *at += end;
            Ok(Some(Piece::Word(rest[..end].to_owned())))
        }
    }
}

fn skip_blank(src: &str, at: &mut usize) {
    while src[*at..].starts_with(char::is_whitespace) {
        *at += src[*at..].chars().next().map_or(1, char::len_utf8);
    }
}

/// The rest of a call, raw: to the end of the line, or to the `]`
/// that closes the call when it is nested, brackets inside it
/// balanced.
fn raw_rest(src: &str, at: &mut usize, nested: bool, verb: &str) -> Result<String, Diagnostic> {
    skip_blank(src, at);
    let rest = &src[*at..];
    if !nested {
        *at = src.len();
        return Ok(rest.trim_end().to_owned());
    }
    let mut depth = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '[' => depth += 1,
            ']' if depth == 0 => {
                *at += i + 1;
                return Ok(rest[..i].trim_end().to_owned());
            }
            ']' => depth -= 1,
            _ => {}
        }
    }
    Err(malformed(verb, "a [ without its ]"))
}

fn malformed(verb: &str, what: &str) -> Diagnostic {
    Diagnostic::Malformed { verb: verb.to_owned(), what: what.to_owned() }
}

/// A piece as the value its place takes: a literal parsed to the
/// type, or a call checked to give it.
fn typed(piece: Piece, ty: ValueType, verb: &Command, place: &str) -> Result<Arg, Diagnostic> {
    let bad = |got: String| Diagnostic::BadValue {
        verb: verb.name.clone(),
        place: place.to_owned(),
        expected: ty.expected(),
        got,
    };
    match piece {
        Piece::Word(text) | Piece::Quoted(text) => {
            let value = match ty {
                ValueType::Int | ValueType::Callsign | ValueType::Date | ValueType::Bool => {
                    ty.parse(&text)
                }
                ValueType::MsgList => text
                    .parse::<i64>()
                    .ok()
                    .map(|n| Value::MsgList(n.to_string()))
                    .or_else(|| ty.parse(&text)),
                ValueType::Word | ValueType::Text => ty.parse(&text),
            };
            value.map(Arg::Value).ok_or_else(|| bad(text))
        }
        Piece::Call(call) => {
            let gives = call.verb.returns;
            let fits = gives == Some(ty)
                || (gives == Some(ValueType::Int) && ty == ValueType::MsgList)
                || (gives == Some(ValueType::Word) && ty == ValueType::Text);
            if fits {
                Ok(Arg::Call(Box::new(call)))
            } else {
                Err(bad(format!("[{}]", call.verb.name.to_ascii_lowercase())))
            }
        }
    }
}

/// A default, read as anything typed is.
fn default(
    text: &str,
    ty: ValueType,
    verb: &Command,
    place: &str,
    rows: &dyn Defined,
) -> Result<Arg, Diagnostic> {
    let piece = if let Some(inner) = text.strip_prefix('[') {
        let mut at = 0;
        Piece::Call(read_call(inner, &mut at, rows, true)?)
    } else {
        Piece::Word(text.to_owned())
    };
    typed(piece, ty, verb, place)
}

fn read_call(
    src: &str,
    at: &mut usize,
    rows: &dyn Defined,
    nested: bool,
) -> Result<Call, Diagnostic> {
    skip_blank(src, at);
    let rest = &src[*at..];
    let end = rest
        .char_indices()
        .find(|&(_, c)| c.is_whitespace() || c == ']' || c == '[')
        .map_or(rest.len(), |(i, _)| i);
    let word = &rest[..end];
    let verb = rows.command(word).ok_or_else(|| Diagnostic::Unknown(word.to_owned()))?;
    *at += end;
    let usage = || Diagnostic::Usage(verb.usage());
    let mut params: Vec<Arg> = Vec::new();
    let mut quals: BTreeMap<String, Arg> = BTreeMap::new();
    let mut next = 0;
    loop {
        // A text parameter takes the rest of the call as it was typed.
        if let Some(param) = verb.params.get(next)
            && param.ty == ValueType::Text
        {
            let text = raw_rest(src, at, nested, &verb.name)?;
            if text.is_empty() {
                match &param.default {
                    Some(d) => params.push(Arg::Value(Value::Text(d.clone()))),
                    None => return Err(usage()),
                }
            } else {
                params.push(Arg::Value(Value::Text(text)));
            }
            next += 1;
            break;
        }
        let Some(piece) = piece(src, at, rows, nested, &verb.name)? else {
            break;
        };
        if let Piece::Word(word) = &piece
            && let Some(rest) = word.strip_prefix('/')
        {
            let (qname, given) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_owned())),
                None => (rest, None),
            };
            let qual = verb.quals.iter().find(|q| q.answers_to(qname)).ok_or_else(usage)?;
            let value = match (qual.ty, given) {
                (None, None) => Arg::Value(Value::Flag),
                (Some(ty), Some(given)) if given.is_empty() => {
                    // `/name=` and then a bracket or a quote.
                    let Some(next_piece) = piece_after_equals(src, at, rows, nested, &verb.name)?
                    else {
                        return Err(usage());
                    };
                    typed(next_piece, ty, &verb, &format!("/{}", qual.name))?
                }
                (Some(ty), Some(given)) => {
                    typed(Piece::Word(given), ty, &verb, &format!("/{}", qual.name))?
                }
                (None, Some(_)) | (Some(_), None) => return Err(usage()),
            };
            quals.insert(qual.name.clone(), value);
            continue;
        }
        let param = match verb.params.get(next) {
            Some(p) => p,
            None => match verb.params.last() {
                Some(p) if p.repeats => p,
                _ => return Err(usage()),
            },
        };
        params.push(typed(piece, param.ty, &verb, &param.name)?);
        next += 1;
    }
    for param in &verb.params[next.min(verb.params.len())..] {
        match &param.default {
            Some(d) => params.push(default(d, param.ty, &verb, &param.name, rows)?),
            None if param.repeats && next > 0 => {}
            None => return Err(usage()),
        }
    }
    for qual in &verb.quals {
        if let (Some(d), Some(ty), false) = (&qual.default, qual.ty, quals.contains_key(&qual.name))
        {
            quals.insert(
                qual.name.clone(),
                default(d, ty, &verb, &format!("/{}", qual.name), rows)?,
            );
        }
    }
    Ok(Call { verb, params, quals })
}

/// The value after `/name=` when it did not end with the word: a
/// bracketed call or a quoted string starting right there.
fn piece_after_equals(
    src: &str,
    at: &mut usize,
    rows: &dyn Defined,
    nested: bool,
    verb: &str,
) -> Result<Option<Piece>, Diagnostic> {
    if src[*at..].starts_with('[') || src[*at..].starts_with('"') {
        piece(src, at, rows, nested, verb)
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::{DateSpec, Definitions};
    use crate::types::station;

    const ROWS: &str = r#"
command "l*ist" category="Mail" help="List" returns="msglist" {
    param "range" type="msglist" default="[new]"
    qual "fr*om" type="callsign"
    qual "si*nce" type="date"
}
command "n*ew" category="Mail" help="New" returns="msglist"
command "m*e" category="Info" help="Me" returns="callsign"
command "v*ersion" category="Info" help="Version" returns="word"
command "s*end" category="Mail" help="Send" {
    param "to" type="callsign"
    param "subject" type="text"
}
command "b*ye" category="Session" help="Bye"
"#;

    fn rows() -> Definitions {
        Definitions::parse(ROWS).unwrap()
    }

    fn call(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn a_nested_call_is_read_as_a_call_and_a_literal_as_its_value() {
        let t = rows();
        let got = read("list [new] /from=[me] /since=0901", &t).unwrap();
        assert_eq!(got.verb.name, "LIST");
        let Arg::Call(range) = &got.params[0] else { panic!("a call") };
        assert_eq!((range.verb.name.as_str(), range.params.len()), ("NEW", 0));
        let Arg::Call(from) = &got.quals["FROM"] else { panic!("a call") };
        assert_eq!(from.verb.name, "ME");
        assert_eq!(
            got.quals["SINCE"],
            Arg::Value(Value::Date(DateSpec { year: None, month: 9, day: 1 }))
        );
        let tight = read("list /since=[new]/from=[me]", &t).unwrap_err();
        assert_eq!(
            tight.to_string(),
            "*** LIST: /SINCE takes a date, MMDD or YYYYMMDD, not \"[new]\""
        );
        let tight = read("list/from=[me]", &t).unwrap_err();
        assert_eq!(tight.to_string(), "*** Unknown command: list/from=");
    }

    #[test]
    fn a_default_is_read_like_anything_typed_and_may_be_a_call() {
        let t = rows();
        let got = read("list", &t).unwrap();
        let Arg::Call(range) = &got.params[0] else { panic!("the default is a call") };
        assert_eq!(range.verb.name, "NEW");
        assert!(got.quals.is_empty());
    }

    #[test]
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
    }

    #[test]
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
