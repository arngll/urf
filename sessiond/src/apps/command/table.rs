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

use kdl::{KdlDocument, KdlNode, KdlValue};

use super::read::Rows;
use crate::apps::node::command::HelpEntry;
use crate::types::station;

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
    Nothing,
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

/// One row: a verb and what it takes.  Who may use it is the stack's
/// business: a table is pushed for those who may use all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verb {
    pub name: String,
    pub least: usize,
    pub category: String,
    pub help: String,
    pub params: Vec<Param>,
    pub quals: Vec<Qual>,
    /// What a call to it is worth; none, a statement.
    pub returns: Option<ValueType>,
}

/// The rows of one parser.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Word(s) | Self::Text(s) | Self::MsgList(s) => f.write_str(s),
            Self::Callsign(id) => write!(f, "{id}"),
            Self::Date(DateSpec { year: Some(y), month, day }) => {
                write!(f, "{y:04}{month:02}{day:02}")
            }
            Self::Date(DateSpec { year: None, month, day }) => write!(f, "{month:02}{day:02}"),
            Self::Flag | Self::Nothing => Ok(()),
        }
    }
}

impl Value {
    /// The type this value is, when it is one a row can ask for.
    pub fn ty(&self) -> Option<ValueType> {
        Some(match self {
            Self::Int(_) => ValueType::Int,
            Self::Word(_) => ValueType::Word,
            Self::Text(_) => ValueType::Text,
            Self::Callsign(_) => ValueType::Callsign,
            Self::Date(_) => ValueType::Date,
            Self::MsgList(_) => ValueType::MsgList,
            Self::Flag | Self::Nothing => return None,
        })
    }

    /// This value as `ty` takes it: itself, an int as the one-message
    /// list, or nothing.
    pub fn coerce(self, ty: ValueType) -> Option<Self> {
        match (self, ty) {
            (Self::Int(n), ValueType::MsgList) => Some(Self::MsgList(n.to_string())),
            (Self::Word(s), ValueType::Text) => Some(Self::Text(s)),
            (value, ty) if value.ty() == Some(ty) => Some(value),
            _ => None,
        }
    }
}

impl ValueType {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "int" => Self::Int,
            "word" => Self::Word,
            "text" => Self::Text,
            "callsign" => Self::Callsign,
            "date" => Self::Date,
            "msglist" => Self::MsgList,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Word => "word",
            Self::Text => "text",
            Self::Callsign => "callsign",
            Self::Date => "date",
            Self::MsgList => "msglist",
        }
    }

    fn expected(self) -> &'static str {
        match self {
            Self::Int => "an integer",
            Self::Word => "a word",
            Self::Text => "text",
            Self::Callsign => "a callsign",
            Self::Date => "a date, MMDD or YYYYMMDD",
            Self::MsgList => "a message list",
        }
    }

    fn parse(self, text: &str) -> Option<Value> {
        Some(match self {
            Self::Int => Value::Int(text.parse().ok()?),
            Self::Word => Value::Word(text.to_owned()),
            Self::Text => Value::Text(text.to_owned()),
            Self::Callsign => Value::Callsign(station::Id::parse(text).ok()?),
            Self::Date => Value::Date(date(text)?),
            Self::MsgList => Value::MsgList(text.to_owned()),
        })
    }
}

fn date(text: &str) -> Option<DateSpec> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match text.len() {
        4 => (None, text),
        8 => (Some(text[..4].parse::<i16>().ok()?), &text[4..]),
        _ => return None,
    };
    let month: u8 = rest[..2].parse().ok()?;
    let day: u8 = rest[2..].parse().ok()?;
    jiff::civil::Date::new(year.unwrap_or(2000), month as i8, day as i8).ok()?;
    Some(DateSpec { year, month, day })
}

/// A name with its least truncation marked: `l*ist` is `LIST`, 1.
fn truncated(name: &str) -> Option<(String, usize)> {
    let star = name.find('*')?;
    if star == 0 || name[star + 1..].contains('*') {
        return None;
    }
    Some((name.replace('*', "").to_ascii_uppercase(), star))
}

/// Whether `word` names `name` under its truncation rule.
fn answers(name: &str, least: usize, word: &str) -> bool {
    word.len() >= least
        && word.len() <= name.len()
        && name.as_bytes()[..word.len()].eq_ignore_ascii_case(word.as_bytes())
}

/// `L[IST]`: the name with what may be left off bracketed.
fn bracketed(name: &str, least: usize) -> String {
    if least >= name.len() {
        name.to_owned()
    } else {
        format!("{}[{}]", &name[..least], &name[least..])
    }
}

fn string_arg(node: &KdlNode, what: &str) -> Result<String, Error> {
    node.get(0)
        .and_then(KdlValue::as_string)
        .map(str::to_owned)
        .ok_or_else(|| Error::Row(format!("{what} needs a name")))
}

fn string_prop(node: &KdlNode, key: &str) -> Option<String> {
    node.get(key).and_then(KdlValue::as_string).map(str::to_owned)
}

fn default_prop(node: &KdlNode) -> Option<String> {
    node.get("default").map(|v| match v {
        KdlValue::String(s) => s.clone(),
        other => other.to_string(),
    })
}

impl Verb {
    /// Whether `word` is this verb by its truncation rule.
    pub fn answers_to(&self, word: &str) -> bool {
        answers(&self.name, self.least, word)
    }

    /// The name with what may be left off bracketed: `L[IST]`.
    pub fn short(&self) -> String {
        bracketed(&self.name, self.least)
    }

    /// The usage line: the short name, then each parameter and
    /// qualifier as it is written.
    pub fn usage(&self) -> String {
        let mut out = self.short();
        for p in &self.params {
            out.push(' ');
            if p.repeats {
                out.push_str(&format!("{}...", p.name));
            } else if p.default.is_some() {
                out.push_str(&format!("[{}]", p.name));
            } else {
                out.push_str(&p.name);
            }
        }
        for q in &self.quals {
            out.push(' ');
            match q.ty {
                Some(ty) => out.push_str(&format!("[/{}={}]", q.short(), ty.name())),
                None => out.push_str(&format!("[/{}]", q.short())),
            }
        }
        out
    }

    fn from_node(node: &KdlNode) -> Result<Self, Error> {
        let raw = string_arg(node, "a verb")?;
        let (name, least) = truncated(&raw).ok_or_else(|| {
            Error::Row(format!("verb \"{raw}\" needs a * at its least truncation"))
        })?;
        let mut verb =
            Self {
                category: string_prop(node, "category")
                    .ok_or_else(|| Error::Row(format!("verb {name} needs a category")))?,
                help: string_prop(node, "help")
                    .ok_or_else(|| Error::Row(format!("verb {name} needs help text")))?,
                returns: match string_prop(node, "returns") {
                    None => None,
                    Some(t) => Some(ValueType::named(&t).ok_or_else(|| {
                        Error::Row(format!("verb {name}: returns no type \"{t}\""))
                    })?),
                },
                name,
                least,
                params: Vec::new(),
                quals: Vec::new(),
            };
        for child in node.children().map(KdlDocument::nodes).unwrap_or_default() {
            match child.name().value() {
                "param" => {
                    let pname = string_arg(child, "a param")?;
                    let ty = string_prop(child, "type").unwrap_or_default();
                    let ty = ValueType::named(&ty).ok_or_else(|| {
                        Error::Row(format!(
                            "verb {}: parameter {pname} has no type \"{ty}\"",
                            verb.name
                        ))
                    })?;
                    if verb.params.last().is_some_and(|p| p.repeats) {
                        return Err(Error::Row(format!(
                            "verb {}: a repeating parameter must be last",
                            verb.name
                        )));
                    }
                    verb.params.push(Param {
                        name: pname,
                        ty,
                        default: default_prop(child),
                        repeats: child.get("repeats").and_then(KdlValue::as_bool) == Some(true),
                    });
                }
                "qual" => {
                    let raw = string_arg(child, "a qual")?;
                    let (qname, least) = truncated(&raw).ok_or_else(|| {
                        Error::Row(format!(
                            "verb {}: qualifier \"{raw}\" needs a * at its least truncation",
                            verb.name
                        ))
                    })?;
                    let ty = match string_prop(child, "type") {
                        None => None,
                        Some(t) => Some(ValueType::named(&t).ok_or_else(|| {
                            Error::Row(format!(
                                "verb {}: qualifier {qname} has no type \"{t}\"",
                                verb.name
                            ))
                        })?),
                    };
                    verb.quals.push(Qual { name: qname, least, ty, default: default_prop(child) });
                }
                other => {
                    return Err(Error::Row(format!(
                        "verb {}: a row has params and quals, not \"{other}\"",
                        verb.name
                    )));
                }
            }
        }
        Ok(verb)
    }
}

impl Qual {
    fn short(&self) -> String {
        bracketed(&self.name, self.least)
    }

    fn answers_to(&self, word: &str) -> bool {
        answers(&self.name, self.least, word)
    }
}

impl Rows for Table {
    fn row(&self, word: &str) -> Option<Verb> {
        Table::row(self, word).cloned()
    }
}

/// The words of a line with where each starts, so a `text` parameter
/// can take the rest of the line as it was typed.
fn words(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut at = 0;
    for piece in line.split(char::is_whitespace) {
        if !piece.is_empty() {
            out.push((at, piece));
        }
        at += piece.len() + 1;
    }
    out
}

impl Table {
    /// The rows in `kdl`, checked: one `*` in a name, no two verbs
    /// answering to one word, a repeating parameter last.
    pub fn parse(kdl: &str) -> Result<Self, Error> {
        let doc: KdlDocument = kdl.parse().map_err(|e: kdl::KdlError| Error::Kdl(e.to_string()))?;
        let mut verbs = Vec::new();
        for node in doc.nodes() {
            if node.name().value() != "verb" {
                return Err(Error::Row(format!(
                    "a table is verbs, not \"{}\"",
                    node.name().value()
                )));
            }
            let verb = Verb::from_node(node)?;
            for other in &verbs {
                let other: &Verb = other;
                let shared =
                    verb.name.bytes().zip(other.name.bytes()).take_while(|(a, b)| a == b).count();
                let least = verb.least.max(other.least);
                if shared >= least {
                    return Err(Error::Row(format!(
                        "verbs {} and {} both answer to {}",
                        other.name,
                        verb.name,
                        &verb.name[..least]
                    )));
                }
            }
            verbs.push(verb);
        }
        Ok(Self { verbs })
    }

    pub fn verbs(&self) -> &[Verb] {
        &self.verbs
    }

    /// The row `word` names, by its truncation rule.
    pub fn row(&self, word: &str) -> Option<&Verb> {
        self.verbs.iter().find(|v| v.answers_to(word))
    }

    /// `line` against the rows.
    pub fn resolve(&self, line: &str) -> Result<Invocation<'_>, Diagnostic> {
        let words = words(line);
        let Some(&(_, first)) = words.first() else {
            return Err(Diagnostic::Unknown(String::new()));
        };
        let verb = self
            .verbs
            .iter()
            .find(|v| v.answers_to(first))
            .ok_or_else(|| Diagnostic::Unknown(first.to_owned()))?;
        let usage = || Diagnostic::Usage(verb.usage());
        let bad = |place: String, ty: ValueType, got: &str| Diagnostic::BadValue {
            verb: verb.name.clone(),
            place,
            expected: ty.expected(),
            got: got.to_owned(),
        };
        let mut params: Vec<Value> = Vec::new();
        let mut quals: BTreeMap<String, Value> = BTreeMap::new();
        let mut next = 0;
        for &(start, word) in &words[1..] {
            if let Some(rest) = word.strip_prefix('/') {
                let (qname, given) = match rest.split_once('=') {
                    Some((n, v)) => (n, Some(v)),
                    None => (rest, None),
                };
                let qual = verb.quals.iter().find(|q| q.answers_to(qname)).ok_or_else(usage)?;
                let value = match (qual.ty, given) {
                    (None, None) => Value::Flag,
                    (Some(ty), Some(given)) => {
                        ty.parse(given).ok_or_else(|| bad(format!("/{}", qual.name), ty, given))?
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
            let text = if param.ty == ValueType::Text { line[start..].trim_end() } else { word };
            params
                .push(param.ty.parse(text).ok_or_else(|| bad(param.name.clone(), param.ty, text))?);
            next += 1;
            if param.ty == ValueType::Text {
                break;
            }
        }
        for param in &verb.params[next.min(verb.params.len())..] {
            match &param.default {
                Some(default) => params.push(
                    param
                        .ty
                        .parse(default)
                        .ok_or_else(|| bad(param.name.clone(), param.ty, default))?,
                ),
                None if param.repeats && next > 0 => {}
                None => return Err(usage()),
            }
        }
        for qual in &verb.quals {
            if let (Some(default), Some(ty), false) =
                (&qual.default, qual.ty, quals.contains_key(&qual.name))
            {
                quals.insert(
                    qual.name.clone(),
                    ty.parse(default).ok_or_else(|| bad(format!("/{}", qual.name), ty, default))?,
                );
            }
        }
        Ok(Invocation { verb, params, quals })
    }

    /// The rows as help entries.
    pub fn help(&self) -> Vec<HelpEntry> {
        self.verbs
            .iter()
            .map(|v| HelpEntry {
                command: Cow::Owned(v.short()),
                description: Cow::Owned(v.help.clone()),
                category: Cow::Owned(v.category.clone()),
            })
            .collect()
    }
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
verb "k*ill" category="Mail" help="Kill messages" {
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
        assert_eq!(
            list.usage(),
            "L[IST] [range] [/SI[NCE]=date] [/FR[OM]=callsign] [/MI[NE]] [/PA[GE]=int]"
        );
        assert_eq!(t.verbs()[1].usage(), "R[EAD] range");
        assert_eq!(t.verbs()[2].usage(), "K[ILL] range...");
        assert_eq!(t.verbs()[3].usage(), "S[END] to subject");
    }

    #[test]
    fn a_verb_answers_to_its_truncations_and_nothing_else() {
        let t = mail();
        for word in ["l", "LI", "lis", "List"] {
            assert_eq!(t.resolve(word).unwrap().verb.name, "LIST", "{word}");
        }
        assert_eq!(t.resolve("lisx").unwrap_err().to_string(), "*** Unknown command: lisx");
        assert_eq!(t.resolve("lists 1").unwrap_err().to_string(), "*** Unknown command: lists");
    }

    #[test]
    fn parameters_and_qualifiers_are_typed_and_defaulted() {
        let t = mail();
        let full = t.resolve("l 42 /si=0901 /fr=k1abc /mi /pa=500").unwrap();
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
        let bare = t.resolve("l").unwrap();
        assert_eq!(bare.params, vec![Value::MsgList("[new]".into())]);
        assert_eq!(bare.quals, BTreeMap::from([("PAGE".to_string(), Value::Int(1500))]));
        let dated = t.resolve("l /since=20260901").unwrap();
        assert_eq!(
            dated.quals["SINCE"],
            Value::Date(DateSpec { year: Some(2026), month: 9, day: 1 })
        );
        let many = t.resolve("k 1 2 3").unwrap();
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
    fn a_text_parameter_takes_the_rest_of_the_line() {
        let t = mail();
        let sent = t.resolve("s k1abc hello / world [x]  ").unwrap();
        assert_eq!(
            sent.params,
            vec![Value::Callsign(call("K1ABC")), Value::Text("hello / world [x]".into())]
        );
    }

    #[test]
    fn a_line_that_does_not_fit_its_row_shows_the_usage() {
        let t = mail();
        let usage =
            "*** Usage: L[IST] [range] [/SI[NCE]=date] [/FR[OM]=callsign] [/MI[NE]] [/PA[GE]=int]";
        assert_eq!(t.resolve("l /sx=1").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l 1 2").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l /mine=yes").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l /s=0901").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("r").unwrap_err().to_string(), "*** Usage: R[EAD] range");
        assert_eq!(
            t.resolve("l /pa=lots").unwrap_err().to_string(),
            "*** LIST: /PAGE takes an integer, not \"lots\""
        );
        assert_eq!(
            t.resolve("l /fr=not-a-call").unwrap_err().to_string(),
            "*** LIST: /FROM takes a callsign, not \"not-a-call\""
        );
        assert_eq!(
            t.resolve("l /si=0931").unwrap_err().to_string(),
            "*** LIST: /SINCE takes a date, MMDD or YYYYMMDD, not \"0931\""
        );
        assert_eq!(
            t.resolve("s toolongcall x").unwrap_err().to_string(),
            "*** SEND: to takes a callsign, not \"toolongcall\""
        );
    }

    #[test]
    fn help_is_the_rows() {
        let t = mail();
        assert_eq!(
            t.help()
                .iter()
                .map(|e| format!("{} {} {}", e.category, e.command, e.description))
                .collect::<Vec<_>>(),
            [
                "Mail L[IST] List messages",
                "Mail R[EAD] Read messages",
                "Mail K[ILL] Kill messages",
                "Mail S[END] Send a message"
            ]
        );
    }

    #[test]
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
