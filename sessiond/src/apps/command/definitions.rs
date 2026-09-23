// SPDX-License-Identifier: MIT

//! Command definitions: one KDL `command` node per command, which
//! declares its name with its least truncation, what it returns, its
//! parameters and qualifiers with their types, and the constraints
//! over them.  One definition drives the reader, the usage line, the
//! help entry and the short form.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;

use kdl::{KdlDocument, KdlNode, KdlValue};

use super::read::{Defined, Named};
use crate::apps::node::command::HelpEntry;
use crate::types::{message, station};

/// The special forms: reserved words the reader evaluates by its own
/// rules, which no definition and no macro may take as a name.
pub(crate) const SPECIAL_FORMS: &[&str] = &["def", "end", "if", "else", "for", "while", "until"];

/// What a parameter or qualifier takes from the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueType {
    Int,
    Word,
    Text,
    Station,
    Date,
    MsgList,
    Bool,
    Command,
}

/// A month and day as the user wrote them, and the year when given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DateSpec {
    pub year: Option<i16>,
    pub month: i8,
    pub day: i8,
}

/// A value taken from the line, typed by its definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Int(i64),
    Word(String),
    Text(String),
    Station(station::Id),
    Date(DateSpec),
    MsgList(message::Selection),
    Bool(bool),
    Command(String),
}

/// What a value must satisfy beyond its type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Check {
    /// An int within these bounds.
    pub range: Option<(i64, i64)>,
    /// A word among these.
    pub values: Vec<String>,
}

/// A positional parameter: `min` to `max` pieces of the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Param {
    pub name: String,
    pub ty: ValueType,
    pub default: Option<String>,
    pub min: usize,
    pub max: usize,
    pub check: Check,
    pub help: Option<String>,
}

/// A `/qualifier`, with its own least truncation; a `bool` one is
/// given, denied with `=no`, or negated with a `no` prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Qual {
    pub name: String,
    pub least: usize,
    pub ty: ValueType,
    pub default: Option<String>,
    pub check: Check,
    pub optional: bool,
    pub help: Option<String>,
}

/// One command: its name, what it returns, its arguments and the
/// constraints over them.  Who may use it is the stack's business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Command {
    pub name: String,
    pub least: usize,
    pub category: String,
    pub help: String,
    pub params: Vec<Param>,
    pub quals: Vec<Qual>,
    /// What evaluating it is worth; none, a statement.
    pub returns: Option<ValueType>,
    /// Evaluating it exits the REPL.
    pub exits: bool,
    /// Groups of qualifiers of which at most one may be given.
    pub exclusive: Vec<Vec<String>>,
    /// The operation a call to it is bound to, CLD's ROUTINE: the
    /// command's name in lower case unless the definition says.
    pub bind: String,
}

/// The commands of one definitions file, and its abbreviations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Definitions {
    commands: Vec<Command>,
    abbrevs: Vec<Abbrev>,
    /// The command set the file binds, `binds "BbsCommands"`.
    binds: Option<String>,
}

/// An abbreviation: a word that stands for the start of a line,
/// `SP` for `send /personal`, matched whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Abbrev {
    pub name: String,
    pub expansion: String,
}

/// A line bound to its command: the typed values, defaults filled
/// in, qualifiers by their full names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Invocation<'t> {
    pub verb: &'t Command,
    pub params: Vec<Value>,
    pub quals: BTreeMap<String, Value>,
    pub given: Vec<String>,
}

impl Invocation<'_> {
    /// The positional value declared as `name`, when the call gave
    /// one; reading a name the command does not declare is the
    /// operation's mistake, and says so.
    pub(crate) fn param(&self, name: &str) -> Result<Option<&Value>, Diagnostic> {
        let at = self
            .verb
            .params
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| self.undeclared(name))?;
        Ok(self.params.get(at))
    }

    /// Every value from the positional `name` on: the repeating
    /// parameter at the end of a call.
    pub(crate) fn params_from(&self, name: &str) -> Result<&[Value], Diagnostic> {
        let at = self
            .verb
            .params
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| self.undeclared(name))?;
        Ok(self.params.get(at..).unwrap_or(&[]))
    }

    /// The qualifier declared as `name`, when the call gave one.
    pub(crate) fn qual(&self, name: &str) -> Result<Option<&Value>, Diagnostic> {
        if !self.verb.quals.iter().any(|q| q.name.eq_ignore_ascii_case(name)) {
            return Err(self.undeclared(&format!("/{name}")));
        }
        Ok(self.quals.get(&name.to_ascii_uppercase()))
    }

    pub(crate) fn was_given(&self, name: &str) -> Result<bool, Diagnostic> {
        if !self.verb.quals.iter().any(|q| q.name.eq_ignore_ascii_case(name)) {
            return Err(self.undeclared(&format!("/{name}")));
        }
        Ok(self.given.iter().any(|g| g.eq_ignore_ascii_case(name)))
    }

    /// Whether the boolean qualifier `name` was given as yes.
    pub(crate) fn flag(&self, name: &str) -> Result<bool, Diagnostic> {
        Ok(matches!(self.qual(name)?, Some(Value::Bool(true))))
    }

    /// The positional `name`, which the definition requires.
    pub(crate) fn required(&self, name: &str) -> Result<&Value, Diagnostic> {
        self.param(name)?.ok_or_else(|| Diagnostic::Usage(self.verb.usage()))
    }

    pub(crate) fn int(&self, name: &str) -> Result<i64, Diagnostic> {
        match self.required(name)? {
            Value::Int(n) => Ok(*n),
            other => Err(self.mistyped(name, ValueType::Int, other)),
        }
    }

    pub(crate) fn int_opt(&self, name: &str) -> Result<Option<i64>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::Int(n)) => Ok(Some(*n)),
            Some(other) => Err(self.mistyped(name, ValueType::Int, other)),
        }
    }

    pub(crate) fn word(&self, name: &str) -> Result<String, Diagnostic> {
        match self.required(name)? {
            Value::Word(w) => Ok(w.clone()),
            other => Err(self.mistyped(name, ValueType::Word, other)),
        }
    }

    pub(crate) fn word_opt(&self, name: &str) -> Result<Option<String>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::Word(w)) => Ok(Some(w.clone())),
            Some(other) => Err(self.mistyped(name, ValueType::Word, other)),
        }
    }

    pub(crate) fn text(&self, name: &str) -> Result<String, Diagnostic> {
        match self.required(name)? {
            Value::Text(t) => Ok(t.clone()),
            other => Err(self.mistyped(name, ValueType::Text, other)),
        }
    }

    pub(crate) fn text_opt(&self, name: &str) -> Result<Option<String>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::Text(t)) => Ok(Some(t.clone())),
            Some(other) => Err(self.mistyped(name, ValueType::Text, other)),
        }
    }

    pub(crate) fn station(&self, name: &str) -> Result<station::Id, Diagnostic> {
        match self.required(name)? {
            Value::Station(id) => Ok(id.clone()),
            other => Err(self.mistyped(name, ValueType::Station, other)),
        }
    }

    fn undeclared(&self, name: &str) -> Diagnostic {
        Diagnostic::Malformed {
            verb: self.verb.name.clone(),
            what: format!("its operation reads {name}, which it does not declare"),
        }
    }

    fn mistyped(&self, name: &str, ty: ValueType, got: &Value) -> Diagnostic {
        Diagnostic::BadValue {
            verb: self.verb.name.clone(),
            place: name.to_owned(),
            expected: ty.expected().to_owned(),
            got: got.to_string(),
        }
    }
}

/// Why a definitions file is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Error {
    Kdl(String),
    Command(String),
}

/// What the user is shown for a line that evaluates to nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Diagnostic {
    Unknown(String),
    Usage(String),
    BadValue { verb: String, place: String, expected: String, got: String },
    Exclusive { verb: String, quals: Vec<String> },
    Malformed { verb: String, what: String },
    Stopped { verb: String, lines: usize },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kdl(e) => write!(f, "not a definitions file: {e}"),
            Self::Command(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for Error {}

impl Diagnostic {
    pub(crate) fn unknown(operation: &str) -> Self {
        Self::Unknown(operation.to_owned())
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(word) => write!(f, "*** Unknown command: {word}"),
            Self::Usage(usage) => write!(f, "*** Usage: {usage}"),
            Self::BadValue { verb, place, expected, got } => {
                write!(f, "*** {verb}: {place} takes {expected}, not \"{got}\"")
            }
            Self::Exclusive { verb, quals } => {
                let named: Vec<String> = quals.iter().map(|q| format!("/{q}")).collect();
                write!(f, "*** {verb}: only one of {}", named.join(", "))
            }
            Self::Malformed { verb, what } => write!(f, "*** {verb}: {what}"),
            Self::Stopped { verb, lines } => write!(f, "*** {verb} stopped after {lines} lines"),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Word(s) | Self::Text(s) => f.write_str(s),
            Self::MsgList(message::Selection::Listed(headers)) => {
                f.write_str(&crate::apps::format::message_list(headers))
            }
            Self::MsgList(selection) => write!(f, "{selection}"),
            Self::Station(id) => write!(f, "{id}"),
            Self::Date(DateSpec { year: Some(y), month, day }) => {
                write!(f, "{y:04}{month:02}{day:02}")
            }
            Self::Date(DateSpec { year: None, month, day }) => write!(f, "{month:02}{day:02}"),
            Self::Bool(true) => f.write_str("yes"),
            Self::Bool(false) => f.write_str("no"),
            Self::Command(name) => f.write_str(name),
        }
    }
}

impl Value {
    /// The type this value is.
    pub(crate) fn ty(&self) -> ValueType {
        match self {
            Self::Int(_) => ValueType::Int,
            Self::Word(_) => ValueType::Word,
            Self::Text(_) => ValueType::Text,
            Self::Station(_) => ValueType::Station,
            Self::Date(_) => ValueType::Date,
            Self::MsgList(_) => ValueType::MsgList,
            Self::Bool(_) => ValueType::Bool,
            Self::Command(_) => ValueType::Command,
        }
    }

    /// This value as `ty` takes it: itself, an int as the one-message
    /// list, a word as text, or nothing.
    pub(crate) fn widen(self, ty: ValueType) -> Option<Self> {
        match (self, ty) {
            (Self::Int(n), ValueType::MsgList) => Some(Self::MsgList(message::Selection::Ids(
                vec![message::Id(u32::try_from(n).ok()?)],
            ))),
            (Self::Word(s), ValueType::Text) => Some(Self::Text(s)),
            (value, ty) if value.ty() == ty => Some(value),
            _ => None,
        }
    }
}

impl ValueType {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "int" => Self::Int,
            "word" => Self::Word,
            "text" => Self::Text,
            "station" => Self::Station,
            "date" => Self::Date,
            "msglist" => Self::MsgList,
            "bool" => Self::Bool,
            "command" => Self::Command,
            _ => return None,
        })
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Word => "word",
            Self::Text => "text",
            Self::Station => "station",
            Self::Date => "date",
            Self::MsgList => "msglist",
            Self::Bool => "bool",
            Self::Command => "command",
        }
    }

    pub(crate) fn expected(self) -> &'static str {
        match self {
            Self::Int => "an integer",
            Self::Word => "a word",
            Self::Text => "text",
            Self::Station => "a station ID",
            Self::Date => "a date, MMDD or YYYYMMDD",
            Self::MsgList => "a message list",
            Self::Bool => "yes or no",
            Self::Command => "a command",
        }
    }

    pub(crate) fn parse(self, text: &str) -> Option<Value> {
        Some(match self {
            Self::Int => Value::Int(text.parse().ok()?),
            Self::Word => Value::Word(text.to_owned()),
            Self::Text => Value::Text(text.to_owned()),
            Self::Station => Value::Station(station::Id::parse(text).ok()?),
            Self::Date => Value::Date(date(text)?),
            Self::MsgList => Value::MsgList(text.parse().ok()?),
            Self::Bool => Value::Bool(match text.to_ascii_lowercase().as_str() {
                "yes" | "true" | "on" => true,
                "no" | "false" | "off" => false,
                _ => return None,
            }),
            Self::Command => Value::Command(text.to_ascii_uppercase()),
        })
    }
}

impl Check {
    /// What this check wants, in the words of a diagnostic, when it
    /// wants anything beyond the type.
    pub(crate) fn expected(&self) -> Option<String> {
        if let Some((lo, hi)) = self.range {
            return Some(format!("{lo}..{hi}"));
        }
        if !self.values.is_empty() {
            return Some(format!("one of {}", self.values.join(", ")));
        }
        None
    }

    /// Whether `value` satisfies this check.
    pub(crate) fn holds(&self, value: &Value) -> bool {
        match value {
            Value::Int(n) => self.range.is_none_or(|(lo, hi)| (lo..=hi).contains(n)),
            Value::Word(w) => {
                self.values.is_empty() || self.values.iter().any(|v| v.eq_ignore_ascii_case(w))
            }
            _ => true,
        }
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
    let month: i8 = rest[..2].parse().ok()?;
    let day: i8 = rest[2..].parse().ok()?;
    jiff::civil::Date::new(year.unwrap_or(2000), month, day).ok()?;
    Some(DateSpec { year, month, day })
}

/// A name with its least truncation marked: `l*ist` is `LIST`, 1.
pub(crate) fn truncated(name: &str) -> Option<(String, usize)> {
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

/// Whether `name` (already uppercased) is a special form.
pub(crate) fn is_special_form(name: &str) -> bool {
    SPECIAL_FORMS.iter().any(|s| s.eq_ignore_ascii_case(name))
}

fn string_arg(node: &KdlNode, what: &str) -> Result<String, Error> {
    node.get(0)
        .and_then(KdlValue::as_string)
        .map(str::to_owned)
        .ok_or_else(|| Error::Command(format!("{what} needs a name")))
}

fn string_prop(node: &KdlNode, key: &str) -> Option<String> {
    node.get(key).and_then(KdlValue::as_string).map(str::to_owned)
}

fn default_prop(node: &KdlNode) -> Option<String> {
    match node.get("default")? {
        KdlValue::String(s) => Some(s.clone()),
        KdlValue::Bool(true) => Some("yes".to_owned()),
        KdlValue::Bool(false) => Some("no".to_owned()),
        KdlValue::Null => None,
        other => Some(other.to_string()),
    }
}

/// `help="…"` on the node, or a `help "…"` child.
fn help_of(node: &KdlNode) -> Option<String> {
    string_prop(node, "help").or_else(|| {
        node.children()?
            .nodes()
            .iter()
            .find(|c| c.name().value() == "help")
            .and_then(|c| c.get(0))
            .and_then(KdlValue::as_string)
            .map(str::to_owned)
    })
}

fn type_prop(node: &KdlNode, command: &str, what: &str) -> Result<ValueType, Error> {
    let ty = string_prop(node, "type").unwrap_or_default();
    ValueType::named(&ty)
        .ok_or_else(|| Error::Command(format!("command {command}: {what} has no type \"{ty}\"")))
}

fn check_of(node: &KdlNode, command: &str, what: &str) -> Result<Check, Error> {
    let range = match string_prop(node, "range") {
        None => None,
        Some(text) => {
            let bounds = text.split_once("..").and_then(|(lo, hi)| {
                Some((lo.trim().parse::<i64>().ok()?, hi.trim().parse::<i64>().ok()?))
            });
            Some(bounds.ok_or_else(|| {
                Error::Command(format!(
                    "command {command}: {what} has a range that is not lo..hi: \"{text}\""
                ))
            })?)
        }
    };
    let values: Vec<String> = node
        .children()
        .map(KdlDocument::nodes)
        .unwrap_or_default()
        .iter()
        .filter(|c| c.name().value() == "values")
        .flat_map(|c| c.entries().iter().filter(|e| e.name().is_none()))
        .filter_map(|e| e.value().as_string())
        .map(str::to_owned)
        .collect();
    Ok(Check { range, values })
}

impl Command {
    /// Whether `word` is this command by its truncation rule.
    pub(crate) fn answers_to(&self, word: &str) -> bool {
        answers(&self.name, self.least, word)
    }

    /// The name with what may be left off bracketed: `L[IST]`.
    pub(crate) fn short(&self) -> String {
        bracketed(&self.name, self.least)
    }

    /// The usage line: the short name, then each parameter and
    /// qualifier as it is written.
    pub(crate) fn usage(&self) -> String {
        let mut out = self.short();
        for p in &self.params {
            out.push(' ');
            let name = if p.max > 1 { format!("{}...", p.name) } else { p.name.clone() };
            if p.min == 0 || p.default.is_some() {
                let _ = write!(out, "[{name}]");
            } else {
                out.push_str(&name);
            }
        }
        for q in &self.quals {
            out.push(' ');
            match q.ty {
                ValueType::Bool => {
                    let _ = write!(out, "[/{}]", q.short());
                }
                ty => {
                    let _ = write!(out, "[/{}={}]", q.short(), ty.name());
                }
            }
        }
        out
    }

    fn from_node(node: &KdlNode) -> Result<Self, Error> {
        let raw = string_arg(node, "a command")?;
        if is_special_form(&raw.replace('*', "")) {
            return Err(Error::Command(format!(
                "{} is a special form and cannot be a command",
                raw.replace('*', "").to_ascii_lowercase()
            )));
        }
        let (name, least) = match truncated(&raw) {
            Some(named) => named,
            None if raw.contains('*') => {
                return Err(Error::Command(format!(
                    "command \"{raw}\" needs one * at its least truncation"
                )));
            }
            None => (raw.to_ascii_uppercase(), raw.len()),
        };
        let returns = match node.get("returns") {
            None | Some(KdlValue::Null) => None,
            Some(KdlValue::String(t)) => Some(ValueType::named(t).ok_or_else(|| {
                Error::Command(format!("command {name}: returns no type \"{t}\""))
            })?),
            Some(other) => {
                return Err(Error::Command(format!("command {name}: returns no type \"{other}\"")));
            }
        };
        let mut command = Self {
            bind: string_prop(node, "bind").unwrap_or_else(|| name.to_ascii_lowercase()),
            category: string_prop(node, "category").unwrap_or_default(),
            help: help_of(node)
                .ok_or_else(|| Error::Command(format!("command {name} needs help text")))?,
            returns,
            exits: node.get("exits").and_then(KdlValue::as_bool) == Some(true),
            name,
            least,
            params: Vec::new(),
            quals: Vec::new(),
            exclusive: Vec::new(),
        };
        for child in node.children().map(KdlDocument::nodes).unwrap_or_default() {
            match child.name().value() {
                "help" => {}
                "args" => {
                    for arg in child.children().map(KdlDocument::nodes).unwrap_or_default() {
                        command.arg(arg, false)?;
                    }
                }
                "param" | "qual" | "exclusive" => {
                    return Err(Error::Command(format!(
                        "command {}: params and quals go inside args",
                        command.name
                    )));
                }
                other => {
                    return Err(Error::Command(format!(
                        "command {}: a command has help and args, not \"{other}\"",
                        command.name
                    )));
                }
            }
        }
        Ok(command)
    }

    /// One node inside `args`: a param, a qual, or a constraint over
    /// the quals inside it.
    fn arg(&mut self, node: &KdlNode, inside_exclusive: bool) -> Result<(), Error> {
        match node.name().value() {
            "param" if inside_exclusive => Err(Error::Command(format!(
                "command {}: exclusive groups qualifiers, not a param",
                self.name
            ))),
            "param" => {
                let pname = string_arg(node, "a param")?;
                let ty = type_prop(node, &self.name, &format!("parameter {pname}"))?;
                let min = node
                    .get("min")
                    .and_then(KdlValue::as_integer)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(1);
                let max = node
                    .get("max")
                    .and_then(KdlValue::as_integer)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(1);
                if min > max {
                    return Err(Error::Command(format!(
                        "command {}: parameter {pname} has min {min} above max {max}",
                        self.name
                    )));
                }
                if self.params.last().is_some_and(|p| p.max > 1) {
                    return Err(Error::Command(format!(
                        "command {}: a repeating parameter must be last",
                        self.name
                    )));
                }
                let check = check_of(node, &self.name, &format!("parameter {pname}"))?;
                self.params.push(Param {
                    help: help_of(node),
                    name: pname,
                    ty,
                    default: default_prop(node),
                    min,
                    max,
                    check,
                });
                Ok(())
            }
            "qual" => {
                let raw = string_arg(node, "a qual")?;
                let (qname, least) = match truncated(&raw) {
                    Some(named) => named,
                    None if raw.contains('*') => {
                        return Err(Error::Command(format!(
                            "command {}: qualifier \"{raw}\" needs one * at its least truncation",
                            self.name
                        )));
                    }
                    None => (raw.to_ascii_uppercase(), raw.len()),
                };
                let ty = type_prop(node, &self.name, &format!("qualifier {qname}"))?;
                let check = check_of(node, &self.name, &format!("qualifier {qname}"))?;
                self.quals.push(Qual {
                    help: help_of(node),
                    name: qname,
                    least,
                    ty,
                    default: default_prop(node),
                    check,
                    optional: node.get("min").and_then(KdlValue::as_integer) == Some(0),
                });
                Ok(())
            }
            "exclusive" if inside_exclusive => {
                Err(Error::Command(format!("command {}: exclusive inside exclusive", self.name)))
            }
            "exclusive" => {
                let before = self.quals.len();
                for inner in node.children().map(KdlDocument::nodes).unwrap_or_default() {
                    self.arg(inner, true)?;
                }
                let group: Vec<String> =
                    self.quals[before..].iter().map(|q| q.name.clone()).collect();
                self.exclusive.push(group);
                Ok(())
            }
            other => Err(Error::Command(format!(
                "command {}: args holds params, quals and exclusive, not \"{other}\"",
                self.name
            ))),
        }
    }
}

impl Qual {
    pub(crate) fn short(&self) -> String {
        bracketed(&self.name, self.least)
    }

    pub(crate) fn answers_to(&self, word: &str) -> bool {
        answers(&self.name, self.least, word)
    }
}

impl Definitions {
    /// The commands in `kdl`, checked: one `*` in a name, no special
    /// form as a name, no two commands answering to one word, a
    /// repeating parameter last.
    pub(crate) fn parse(kdl: &str) -> Result<Self, Error> {
        let doc: KdlDocument = kdl.parse().map_err(|e: kdl::KdlError| Error::Kdl(e.to_string()))?;
        let mut commands = Vec::new();
        let mut abbrevs = Vec::new();
        let mut binds = None;
        for node in doc.nodes() {
            match node.name().value() {
                "command" => commands.push(Command::from_node(node)?),
                "abbrev" => abbrevs.push(Abbrev::from_node(node)?),
                "binds" => {
                    if binds.is_some() {
                        return Err(Error::Command("a definitions file binds one set".into()));
                    }
                    binds = Some(string_arg(node, "binds")?);
                }
                other => {
                    return Err(Error::Command(format!(
                        "a definitions file is commands, abbrevs and binds, not \"{other}\""
                    )));
                }
            }
        }
        let mut definitions = Self::from_parts(commands, abbrevs)?;
        definitions.binds = binds;
        Ok(definitions)
    }

    /// These commands, checked against each other: no two answer to
    /// one word.
    pub(crate) fn from_commands(commands: Vec<Command>) -> Result<Self, Error> {
        Self::from_parts(commands, Vec::new())
    }

    /// These commands and abbreviations, checked against each other:
    /// no two answer to one word.
    pub(crate) fn from_parts(commands: Vec<Command>, abbrevs: Vec<Abbrev>) -> Result<Self, Error> {
        for (i, abbrev) in abbrevs.iter().enumerate() {
            if abbrevs[..i].iter().any(|a| a.name == abbrev.name) {
                return Err(Error::Command(format!(
                    "abbreviation {} is defined twice",
                    abbrev.name
                )));
            }
            if let Some(command) = commands.iter().find(|c| c.answers_to(&abbrev.name)) {
                return Err(Error::Command(format!(
                    "abbreviation {} and command {} both answer to {}",
                    abbrev.name, command.name, abbrev.name
                )));
            }
        }
        for (i, command) in commands.iter().enumerate() {
            for other in &commands[..i] {
                let shared = command
                    .name
                    .bytes()
                    .zip(other.name.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                let least = command.least.max(other.least);
                if shared >= least {
                    return Err(Error::Command(format!(
                        "commands {} and {} both answer to {}",
                        other.name,
                        command.name,
                        &command.name[..least]
                    )));
                }
            }
        }
        Ok(Self { commands, abbrevs, binds: None })
    }

    /// The command set this file says it binds.
    pub(crate) fn binds(&self) -> Option<&str> {
        self.binds.as_deref()
    }

    /// Whether these commands and `signatures` agree: every command
    /// names an operation the set has, every parameter and qualifier
    /// an operation reads is declared with that type and optionality,
    /// everything declared is read, and every operation is named.
    pub(crate) fn aligned_with(&self, signatures: &[super::eval::Signature]) -> Result<(), String> {
        use super::eval::Reads;
        struct Declared {
            name: String,
            ty: ValueType,
            optional: bool,
        }
        let declared = |what: &str, command: &Command, reads: &[Reads], have: Vec<Declared>| {
            for read in reads {
                let Some(found) = have.iter().find(|d| d.name.eq_ignore_ascii_case(read.name))
                else {
                    return Err(format!(
                        "operation {} reads {what} {}, which {} does not declare",
                        command.bind, read.name, command.name
                    ));
                };
                if found.ty != read.ty || found.optional != read.optional {
                    return Err(format!(
                        "operation {} reads {what} {} as {}{}, but {} declares it {}{}",
                        command.bind,
                        read.name,
                        if read.optional { "optional " } else { "" },
                        read.ty.name(),
                        command.name,
                        if found.optional { "optional " } else { "" },
                        found.ty.name()
                    ));
                }
            }
            for d in &have {
                if !reads.iter().any(|r| r.name.eq_ignore_ascii_case(&d.name)) {
                    return Err(format!(
                        "{} declares {what} {}, which operation {} does not read",
                        command.name, d.name, command.bind
                    ));
                }
            }
            Ok(())
        };
        for command in &self.commands {
            let Some(signature) = signatures.iter().find(|s| s.operation == command.bind) else {
                return Err(format!(
                    "{} binds operation {}, which the set does not have",
                    command.name, command.bind
                ));
            };
            let params: Vec<Declared> = command
                .params
                .iter()
                .map(|p| Declared {
                    name: p.name.clone(),
                    ty: p.ty,
                    optional: p.min == 0 || p.default.is_some(),
                })
                .collect();
            declared("parameter", command, signature.params, params)?;
            let quals: Vec<Declared> = command
                .quals
                .iter()
                .map(|q| Declared { name: q.name.clone(), ty: q.ty, optional: true })
                .collect();
            declared("qualifier", command, signature.quals, quals)?;
        }
        for signature in signatures {
            if !self.commands.iter().any(|c| c.bind == signature.operation) {
                return Err(format!("operation {} is bound by no command", signature.operation));
            }
        }
        Ok(())
    }

    /// What `word` abbreviates, when it is an abbreviation.
    pub(crate) fn abbrev(&self, word: &str) -> Option<&str> {
        self.abbrevs
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(word))
            .map(|a| a.expansion.as_str())
    }

    pub(crate) fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// The command `word` names, by its truncation rule.
    pub(crate) fn command(&self, word: &str) -> Option<&Command> {
        self.commands.iter().find(|c| c.answers_to(word))
    }

    /// `line` against the commands, read for its literal values
    /// alone: a nested call needs the stack to be worth anything.
    pub(crate) fn resolve(&self, line: &str) -> Result<Invocation<'_>, Diagnostic> {
        use super::read::{Arg, Form, read};
        let call = match read(line, self)? {
            Form::Call(call) => call,
            computed => {
                return Err(Diagnostic::Malformed {
                    verb: computed.name(),
                    what: "needs the stack to be worth anything".into(),
                });
            }
        };
        let verb = self.command(&call.verb.name).expect("read found the command here");
        let only = |arg: Arg| match arg {
            Arg::Value(value) => Ok(value),
            Arg::Call(form) | Arg::Widened(form, _) => Err(Diagnostic::Malformed {
                verb: verb.name.clone(),
                what: format!(
                    "[{}] needs the stack to be worth anything",
                    form.name().to_ascii_lowercase()
                ),
            }),
        };
        let params = call.params.into_iter().map(only).collect::<Result<Vec<_>, _>>()?;
        let quals = call
            .quals
            .into_iter()
            .map(|(name, arg)| only(arg).map(|value| (name, value)))
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        Ok(Invocation { verb, params, quals, given: call.given.clone() })
    }

    /// The commands as help entries.
    pub(crate) fn help(&self) -> Vec<HelpEntry> {
        self.commands
            .iter()
            .map(|c| HelpEntry {
                command: c.short(),
                description: c.help.clone(),
                category: c.category.clone(),
            })
            .chain(self.abbrevs.iter().map(|a| HelpEntry {
                command: a.name.clone(),
                description: a.expansion.clone(),
                category: "Abbreviations".to_owned(),
            }))
            .collect()
    }
}

impl Abbrev {
    fn from_node(node: &KdlNode) -> Result<Self, Error> {
        let name = string_arg(node, "an abbrev")?;
        if name.split_whitespace().count() != 1 || name.trim() != name {
            return Err(Error::Command(format!("abbrev \"{name}\" is not one word")));
        }
        if is_special_form(&name) {
            return Err(Error::Command(format!(
                "{} is a special form and cannot be a command",
                name.to_ascii_lowercase()
            )));
        }
        let expansion = node
            .get(1)
            .and_then(KdlValue::as_string)
            .ok_or_else(|| Error::Command(format!("abbrev {name} needs what it stands for")))?;
        Ok(Self { name: name.to_ascii_uppercase(), expansion: expansion.to_owned() })
    }
}

impl Defined for Definitions {
    fn named(&self, word: &str) -> Option<Named> {
        Definitions::abbrev(self, word)
            .map(|a| Named::Abbrev(a.to_owned()))
            .or_else(|| Definitions::command(self, word).cloned().map(Named::Command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[u32]) -> Value {
        Value::MsgList(message::Selection::Ids(v.iter().map(|n| message::Id(*n)).collect()))
    }

    const MAIL: &str = r#"
command "l*ist" category="Mail" help="List messages" {
    args {
        param "range" type="msglist" default="1"
        qual "si*nce" type="date"
        qual "fr*om" type="station"
        qual "mi*ne" type="bool"
        qual "pa*ge" type="int" default=1500
    }
}
command "r*ead" category="Mail" help="Read messages" {
    args {
        param "range" type="msglist"
    }
}
command "k*ill" category="Mail" help="Kill messages" {
    args {
        param "range" type="msglist" max=16
    }
}
command "s*end" category="Mail" help="Send a message" {
    args {
        param "to" type="station"
        param "subject" type="text"
    }
}
"#;

    fn mail() -> Definitions {
        Definitions::parse(MAIL).unwrap()
    }

    fn call(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn a_definitions_file_is_commands_with_declared_truncations() {
        let t = mail();
        let list = &t.commands()[0];
        assert_eq!((list.name.as_str(), list.least), ("LIST", 1));
        assert_eq!(list.short(), "L[IST]");
        assert_eq!(list.params.len(), 1);
        assert_eq!(
            list.quals.iter().map(|q| (q.name.as_str(), q.least)).collect::<Vec<_>>(),
            [("SINCE", 2), ("FROM", 2), ("MINE", 2), ("PAGE", 2)]
        );
        assert_eq!(
            list.usage(),
            "L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]"
        );
        assert_eq!(t.commands()[1].usage(), "R[EAD] range");
        assert_eq!(t.commands()[2].usage(), "K[ILL] range...");
        assert_eq!(t.commands()[3].usage(), "S[END] to subject");
    }

    #[test]
    fn a_name_without_a_star_is_required_whole() {
        for spelling in ["ddu", "ddu*"] {
            let t = Definitions::parse(&format!(
                "command \"{spelling}\" category=\"Files\" help=\"a\""
            ))
            .unwrap();
            assert_eq!(t.resolve("ddu").unwrap().verb.name, "DDU", "{spelling}");
            assert_eq!(t.resolve("DDU").unwrap().verb.name, "DDU", "{spelling}");
            assert_eq!(t.resolve("dd").unwrap_err().to_string(), "*** Unknown command: dd");
            assert_eq!(t.resolve("ddux").unwrap_err().to_string(), "*** Unknown command: ddux");
        }
        assert_eq!(bracketed("DDU", 3), "DDU");
    }

    #[test]
    fn a_command_answers_to_its_truncations_and_nothing_else() {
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
        assert_eq!(full.params, vec![ids(&[42])]);
        assert_eq!(
            full.quals,
            BTreeMap::from([
                ("SINCE".to_string(), Value::Date(DateSpec { year: None, month: 9, day: 1 })),
                ("FROM".to_string(), Value::Station(call("K1ABC"))),
                ("MINE".to_string(), Value::Bool(true)),
                ("PAGE".to_string(), Value::Int(500)),
            ])
        );
        let bare = t.resolve("l").unwrap();
        assert_eq!(bare.params, vec![ids(&[1])]);
        assert_eq!(
            bare.quals,
            BTreeMap::from([
                ("MINE".to_string(), Value::Bool(false)),
                ("PAGE".to_string(), Value::Int(1500)),
            ]),
            "a flag not given is false"
        );
        let dated = t.resolve("l /since=20260901").unwrap();
        assert_eq!(
            dated.quals["SINCE"],
            Value::Date(DateSpec { year: Some(2026), month: 9, day: 1 })
        );
        let many = t.resolve("k 1 2 3").unwrap();
        assert_eq!(many.params, vec![ids(&[1]), ids(&[2]), ids(&[3])]);
    }

    #[test]
    fn a_text_parameter_takes_the_rest_of_the_line() {
        let t = mail();
        let sent = t.resolve("s k1abc hello / world [[x]]  ").unwrap();
        assert_eq!(
            sent.params,
            vec![Value::Station(call("K1ABC")), Value::Text("hello / world [[x]]".into())]
        );
    }

    #[test]
    fn a_line_that_does_not_fit_its_command_shows_the_usage() {
        let t = mail();
        let usage =
            "*** Usage: L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]";
        assert_eq!(t.resolve("l /sx=1").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l 1 2").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("l /s=0901").unwrap_err().to_string(), usage);
        assert_eq!(t.resolve("r").unwrap_err().to_string(), "*** Usage: R[EAD] range");
        assert_eq!(
            t.resolve("l /pa=lots").unwrap_err().to_string(),
            "*** LIST: /PAGE takes an integer, not \"lots\""
        );
        assert_eq!(
            t.resolve("l /fr=not-a-call").unwrap_err().to_string(),
            "*** LIST: /FROM takes a station ID, not \"not-a-call\""
        );
        assert_eq!(
            t.resolve("l /si=0931").unwrap_err().to_string(),
            "*** LIST: /SINCE takes a date, MMDD or YYYYMMDD, not \"0931\""
        );
        assert_eq!(
            t.resolve("s toolongcall x").unwrap_err().to_string(),
            "*** SEND: to takes a station ID, not \"toolongcall\""
        );
    }

    #[test]
    fn help_is_the_commands() {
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
    fn a_definitions_file_that_does_not_hold_together_is_refused() {
        let ambiguous = "command \"l*ist\" category=\"Mail\" help=\"a\"\ncommand \"l*oad\" category=\"Mail\" help=\"b\"\n";
        assert_eq!(
            Definitions::parse(ambiguous).unwrap_err().to_string(),
            "commands LIST and LOAD both answer to L"
        );
        assert_eq!(
            Definitions::parse(
                "command \"l*ist\" help=\"a\" { args { param \"a\" type=\"int\" max=2; param \"b\" type=\"int\" } }"
            )
            .unwrap_err()
            .to_string(),
            "command LIST: a repeating parameter must be last"
        );
        assert_eq!(
            Definitions::parse(
                "command \"l*ist\" help=\"a\" { args { param \"a\" type=\"blob\" } }"
            )
            .unwrap_err()
            .to_string(),
            "command LIST: parameter a has no type \"blob\""
        );
    }

    const SETTLED: &str = r#"
command "l*ist" returns="msglist" help="List messages" {
    args {
        param "range" type="msglist" default="1" help="Which messages"
        qual "si*nce" type="date" help="Only since this date"
        qual "fr*om" type="station"
        qual "mi*ne" type="bool" default=#false
        qual "pa*ge" type="int" default=1500 range="0..65535"
    }
}

command "s*end" returns=#null {
    help "Send a message to a station, or a bulletin to a category"
    args {
        param "to" type="station" help="The station, or the bulletin category"
        param "subject" type="text"
        exclusive {
            qual "pe*rsonal" type="bool" default=#true
            qual "bu*lletin" type="bool" default=#false
            qual "tr*affic" type="bool" default=#false
        }
    }
}

command "k*ill" help="Kill messages" {
    args {
        param "range" type="msglist" min=1 max=3
    }
}

command "w*hat" help="Say a kind" {
    args {
        param "which" type="word" { values "personal" "bulletin" }
    }
}

command "b*ye" help="Leave" exits=#true
"#;

    fn settled() -> Definitions {
        Definitions::parse(SETTLED).unwrap()
    }

    #[test]
    fn a_definitions_file_is_the_settled_shape() {
        let d = settled();
        let list = d.command("list").unwrap();
        assert_eq!(list.help, "List messages");
        assert_eq!(list.returns, Some(ValueType::MsgList));
        assert_eq!(list.params[0].help.as_deref(), Some("Which messages"));
        let send = d.command("send").unwrap();
        assert_eq!(send.help, "Send a message to a station, or a bulletin to a category");
        assert_eq!(send.returns, None);
        assert_eq!(
            send.quals.iter().map(|q| q.name.as_str()).collect::<Vec<_>>(),
            ["PERSONAL", "BULLETIN", "TRAFFIC"]
        );
        assert_eq!(send.exclusive, vec![vec!["PERSONAL", "BULLETIN", "TRAFFIC"]]);
        assert!(!send.exits && d.command("bye").unwrap().exits);
        assert_eq!(
            list.usage(),
            "L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]"
        );
        assert_eq!(d.command("kill").unwrap().usage(), "K[ILL] range...");
        assert_eq!(send.usage(), "S[END] to subject [/PE[RSONAL]] [/BU[LLETIN]] [/TR[AFFIC]]");
    }

    #[test]
    fn a_boolean_qualifier_is_given_denied_or_negated() {
        let d = settled();
        let given = d.resolve("l /mine").unwrap();
        assert_eq!(given.quals["MINE"], Value::Bool(true));
        let denied = d.resolve("l /mine=no").unwrap();
        assert_eq!(denied.quals["MINE"], Value::Bool(false));
        let negated = d.resolve("l /nomine").unwrap();
        assert_eq!(negated.quals["MINE"], Value::Bool(false));
        let short = d.resolve("l /nomi").unwrap();
        assert_eq!(short.quals["MINE"], Value::Bool(false));
        let bare = d.resolve("l").unwrap();
        assert_eq!(bare.quals["MINE"], Value::Bool(false), "the default");
        assert_eq!(
            d.resolve("l /mine=maybe").unwrap_err().to_string(),
            "*** LIST: /MINE takes yes or no, not \"maybe\""
        );
        assert_eq!(
            d.resolve("l /nopage").unwrap_err().to_string(),
            "*** Usage: L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]"
        );
    }

    #[test]
    fn the_rules_a_definition_declares_are_held() {
        let d = settled();
        assert_eq!(
            d.resolve("s /personal /bulletin k1abc hi").unwrap_err().to_string(),
            "*** SEND: only one of /PERSONAL, /BULLETIN, /TRAFFIC"
        );
        assert!(d.resolve("s /bulletin k1abc hi").is_ok());
        assert_eq!(
            d.resolve("l /page=70000").unwrap_err().to_string(),
            "*** LIST: /PAGE takes 0..65535, not \"70000\""
        );
        assert_eq!(
            d.resolve("what other").unwrap_err().to_string(),
            "*** WHAT: which takes one of personal, bulletin, not \"other\""
        );
        assert_eq!(d.resolve("what bulletin").unwrap().params[0], Value::Word("bulletin".into()));
        assert_eq!(d.resolve("k 1 2 3").unwrap().params.len(), 3);
        assert_eq!(d.resolve("k 1 2 3 4").unwrap_err().to_string(), "*** Usage: K[ILL] range...");
        assert_eq!(d.resolve("k").unwrap_err().to_string(), "*** Usage: K[ILL] range...");
    }

    #[test]
    fn a_definitions_file_that_does_not_hold_together_is_refused_in_its_own_terms() {
        assert_eq!(
            Definitions::parse("command \"l*ist\" help=\"a\" { param \"a\" type=\"int\" }")
                .unwrap_err()
                .to_string(),
            "command LIST: params and quals go inside args"
        );
        assert_eq!(
            Definitions::parse(
                "command \"l*ist\" help=\"a\" { args { param \"a\" type=\"int\" min=2 max=1 } }"
            )
            .unwrap_err()
            .to_string(),
            "command LIST: parameter a has min 2 above max 1"
        );
        assert_eq!(
            Definitions::parse(
                "command \"l*ist\" help=\"a\" { args { exclusive { param \"a\" type=\"int\" } } }"
            )
            .unwrap_err()
            .to_string(),
            "command LIST: exclusive groups qualifiers, not a param"
        );
        assert_eq!(
            Definitions::parse("command \"l*ist\" help=\"a\" returns=\"blob\"")
                .unwrap_err()
                .to_string(),
            "command LIST: returns no type \"blob\""
        );
        assert_eq!(
            Definitions::parse("command \"if\" help=\"a\"").unwrap_err().to_string(),
            "if is a special form and cannot be a command"
        );
        assert_eq!(
            Definitions::parse("command \"d*ef\" help=\"a\"").unwrap_err().to_string(),
            "def is a special form and cannot be a command"
        );
    }

    #[test]
    fn a_command_is_a_value() {
        assert_eq!(ValueType::named("command"), Some(ValueType::Command));
        assert_eq!(ValueType::Command.expected(), "a command");
        assert_eq!(ValueType::Command.parse("list"), Some(Value::Command("LIST".into())));
        assert_eq!(Value::Command("LIST".into()).to_string(), "LIST");
        assert_eq!(Value::Command("LIST".into()).ty(), ValueType::Command);
        assert_eq!(Value::Int(7).widen(ValueType::MsgList), Some(ids(&[7])));
        assert_eq!(Value::Word("hi".into()).widen(ValueType::Text), Some(Value::Text("hi".into())));
        assert_eq!(Value::Word("hi".into()).widen(ValueType::Command), None);
        let t = Definitions::parse(
            "command \"r*un\" help=\"Run\" { args { param \"what\" type=\"command\" } }",
        )
        .unwrap();
        assert_eq!(t.resolve("run list").unwrap().params, vec![Value::Command("LIST".into())]);
    }

    #[test]
    fn abbreviations_are_loaded_checked_and_listed() {
        let t = Definitions::parse(
            r#"
command "l*ist" help="List" returns="msglist" {
    args {
        param "range" type="msglist" default="[new]"
        qual "mi*ne" type="bool"
    }
}
abbrev "LM" "list /mine"
abbrev "sp" "send /personal"
"#,
        )
        .unwrap();
        assert_eq!(t.abbrev("lm"), Some("list /mine"));
        assert_eq!(t.abbrev("SP"), Some("send /personal"));
        assert_eq!(t.abbrev("l"), None, "an abbreviation is matched whole");
        assert_eq!(t.abbrev("s"), None);
        let help = t.help();
        let listed: Vec<(&str, &str, &str)> = help
            .iter()
            .map(|e| (e.category.as_ref(), e.command.as_ref(), e.description.as_ref()))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("", "L[IST]", "List"),
                ("Abbreviations", "LM", "list /mine"),
                ("Abbreviations", "SP", "send /personal"),
            ]
        );
        let refused = |kdl: &str| Definitions::parse(kdl).unwrap_err().to_string();
        assert_eq!(
            refused("command \"l*ist\" help=\"List\"\nabbrev \"L\" \"list [new]\""),
            "abbreviation L and command LIST both answer to L"
        );
        assert_eq!(
            refused("abbrev \"SP\" \"send\"\nabbrev \"sp\" \"send /personal\""),
            "abbreviation SP is defined twice"
        );
        assert_eq!(
            refused("abbrev \"end\" \"bye\""),
            "end is a special form and cannot be a command"
        );
        assert_eq!(refused("abbrev \"SP\""), "abbrev SP needs what it stands for");
        assert_eq!(refused("abbrev \"S P\" \"send\""), "abbrev \"S P\" is not one word");
    }

    #[test]
    fn the_schema_describes_what_the_loader_reads() {
        let schema: kdl::KdlDocument =
            include_str!("../../../docs/schema/command-definitions.kdl").parse().unwrap();
        let document = schema.get("document").expect("a KDL schema is one document node");
        let nodes: Vec<&str> = document
            .children()
            .unwrap()
            .nodes()
            .iter()
            .filter(|n| n.name().value() == "node")
            .filter_map(|n| n.get(0).and_then(KdlValue::as_string))
            .collect();
        assert_eq!(nodes, ["command", "abbrev", "binds"]);
    }
}
