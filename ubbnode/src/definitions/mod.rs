// SPDX-License-Identifier: ISC

//! Command definitions.  Each command is one KDL `command` node, which
//! declares its name with its least truncation, what it returns, its
//! parameters and qualifiers with their types, and the constraints on them.
//! The reader, the usage line, the help entry and the short form all come
//! from that one definition.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use std::collections::BTreeMap;
use std::fmt::Write as _;

use bstr::{BStr, BString};
use kdl::{KdlDocument, KdlNode, KdlValue};

use read::{Defined, Named};
use urf::station;
use urf_mail::{message, octets};

pub(crate) mod bind;
pub(crate) mod listing;
pub(crate) mod read;

/// The special forms: reserved words with their own evaluation rules.  No
/// definition or macro may use one as its name.
pub(crate) const SPECIAL_FORMS: &[&str] = &["def", "end", "if", "else", "for", "while", "until"];

/// The type of a parameter, a qualifier or a returned value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueType {
    Int,
    Word,
    Text,
    Station,
    Date,
    MsgList,
    Area,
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

/// A typed value: an argument given on a line, or what a command returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Int(i64),
    Word(BString),
    Text(BString),
    Station(station::Id),
    Date(DateSpec),
    MsgList(message::Selection),
    Numbers(message::Numbers),
    Area(message::TypedArea),
    Bool(bool),
    Command(String),
    Parts(Vec<Part>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub text: BString,
    pub message: Option<message::Name>,
}

impl From<BString> for Part {
    fn from(text: BString) -> Self {
        Self { text, message: None }
    }
}

/// What a value must satisfy beyond its type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Check {
    /// An int within these bounds.
    pub range: Option<(i64, i64)>,
    /// A word among these.
    pub values: Vec<String>,
}

/// A positional parameter, which takes `min` to `max` pieces of the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Param {
    pub name: String,
    pub ty: ValueType,
    pub default: Option<BString>,
    pub min: usize,
    pub max: usize,
    pub check: Check,
    pub spcvals: Vec<Spcval>,
    pub help: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spcval {
    pub word: String,
    pub stands_for: String,
}

impl Param {
    pub(crate) fn stands_for(&self, word: &BStr) -> Option<&str> {
        self.spcvals
            .iter()
            .find(|spcval| spcval.word.as_bytes().eq_ignore_ascii_case(word))
            .map(|spcval| spcval.stands_for.as_str())
    }
}

/// A `/qualifier`, with its own least truncation.  A `bool` qualifier is
/// true when given, and false when given with `=no` or a `no` prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Qual {
    pub name: String,
    pub least: usize,
    pub ty: ValueType,
    pub default: Option<BString>,
    pub check: Check,
    pub optional: bool,
    pub help: Option<String>,
}

/// One command: its name, what it returns, its arguments and the
/// constraints on them.  Who may use it depends on which definitions are on
/// the stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Command {
    pub name: String,
    pub least: usize,
    pub category: String,
    pub help: String,
    pub params: Vec<Param>,
    pub quals: Vec<Qual>,
    /// The type of value it returns, or `None` if it returns nothing.
    pub returns: Option<ValueType>,
    /// Whether evaluating it exits the REPL.
    pub exits: bool,
    /// Groups of qualifiers of which at most one may be given.
    pub exclusive: Vec<Vec<String>>,
    /// The operation that a call to it is bound to, as with CLD's ROUTINE.
    /// The default is the command's name in lower case.
    pub bind: String,
}

/// The commands of one definitions file, and its abbreviations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Definitions {
    commands: Vec<Command>,
    abbrevs: Vec<Abbrev>,
    /// The command set the file binds, as in `binds "BbsCommands"`.
    binds: Option<String>,
}

/// An abbreviation: a word that stands for the start of a line, as `SP`
/// does for `send /personal`.  It is matched whole, never truncated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Abbrev {
    pub name: String,
    pub expansion: String,
}

/// A call bound to its command, with its values typed, its defaults filled
/// in, and its qualifiers under their full names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Invocation<'t> {
    pub verb: &'t Command,
    pub params: Vec<Value>,
    pub quals: BTreeMap<String, Value>,
    pub given: Vec<String>,
}

impl Invocation<'_> {
    /// The value of the positional parameter `name`, if there is one.  It
    /// is an error to ask for a parameter that the command does not
    /// declare.
    pub(crate) fn param(&self, name: &str) -> Result<Option<&Value>, Diagnostic> {
        let at = self
            .verb
            .params
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| self.undeclared(name))?;
        Ok(self.params.get(at))
    }

    /// The values from the positional parameter `name` on.  This reads a
    /// repeating parameter, which comes last in a call.
    pub(crate) fn params_from(&self, name: &str) -> Result<&[Value], Diagnostic> {
        let at = self
            .verb
            .params
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| self.undeclared(name))?;
        Ok(self.params.get(at..).unwrap_or(&[]))
    }

    /// The value of the qualifier `name`, if there is one.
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

    /// The value of the positional parameter `name`, which the definition
    /// requires.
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

    pub(crate) fn word(&self, name: &str) -> Result<BString, Diagnostic> {
        match self.required(name)? {
            Value::Word(w) => Ok(w.clone()),
            other => Err(self.mistyped(name, ValueType::Word, other)),
        }
    }

    pub(crate) fn word_opt(&self, name: &str) -> Result<Option<BString>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::Word(w)) => Ok(Some(w.clone())),
            Some(other) => Err(self.mistyped(name, ValueType::Word, other)),
        }
    }

    pub(crate) fn text(&self, name: &str) -> Result<BString, Diagnostic> {
        match self.required(name)? {
            Value::Text(t) => Ok(t.clone()),
            other => Err(self.mistyped(name, ValueType::Text, other)),
        }
    }

    pub(crate) fn text_opt(&self, name: &str) -> Result<Option<BString>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::Text(t)) => Ok(Some(t.clone())),
            Some(other) => Err(self.mistyped(name, ValueType::Text, other)),
        }
    }

    pub(crate) fn station(&self, name: &str) -> Result<station::Id, Diagnostic> {
        match self.required(name)? {
            Value::Station(id) => Ok(*id),
            other => Err(self.mistyped(name, ValueType::Station, other)),
        }
    }

    pub(crate) fn msg_list(&self, name: &str) -> Result<message::Selection, Diagnostic> {
        match self.required(name)? {
            Value::MsgList(which) => Ok(which.clone()),
            other => Err(self.mistyped(name, ValueType::MsgList, other)),
        }
    }

    pub(crate) fn msg_list_opt(
        &self,
        name: &str,
    ) -> Result<Option<message::Selection>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::MsgList(which)) => Ok(Some(which.clone())),
            Some(other) => Err(self.mistyped(name, ValueType::MsgList, other)),
        }
    }

    pub(crate) fn msg_lists(&self, name: &str) -> Result<Vec<message::Selection>, Diagnostic> {
        self.params_from(name)?
            .iter()
            .map(|value| match value {
                Value::MsgList(which) => Ok(which.clone()),
                other => Err(self.mistyped(name, ValueType::MsgList, other)),
            })
            .collect()
    }

    pub(crate) fn area(&self, name: &str) -> Result<message::TypedArea, Diagnostic> {
        match self.required(name)? {
            Value::Area(area) => Ok(area.clone()),
            other => Err(self.mistyped(name, ValueType::Area, other)),
        }
    }

    pub(crate) fn area_opt(&self, name: &str) -> Result<Option<message::TypedArea>, Diagnostic> {
        match self.param(name)? {
            None => Ok(None),
            Some(Value::Area(area)) => Ok(Some(area.clone())),
            Some(other) => Err(self.mistyped(name, ValueType::Area, other)),
        }
    }

    pub(crate) fn int_as<T: TryFrom<i64>>(&self, name: &str) -> Result<T, Diagnostic> {
        self.narrowed(name, self.int(name)?)
    }

    pub(crate) fn int_opt_as<T: TryFrom<i64>>(&self, name: &str) -> Result<Option<T>, Diagnostic> {
        self.int_opt(name)?.map(|n| self.narrowed(name, n)).transpose()
    }

    fn narrowed<T: TryFrom<i64>>(&self, name: &str, n: i64) -> Result<T, Diagnostic> {
        T::try_from(n).map_err(|_| {
            let declared = self.verb.params.iter().find(|p| p.name.eq_ignore_ascii_case(name));
            Diagnostic::BadValue {
                verb: self.verb.name.clone(),
                place: name.to_owned(),
                expected: declared
                    .and_then(|p| p.check.expected())
                    .unwrap_or_else(|| ValueType::Int.expected().to_owned()),
                got: n.to_string().into(),
            }
        })
    }

    fn undeclared(&self, name: &str) -> Diagnostic {
        Diagnostic::Malformed {
            verb: self.verb.name.clone(),
            what: format!("its operation reads {name}, which it does not declare").into(),
        }
    }

    fn mistyped(&self, name: &str, ty: ValueType, got: &Value) -> Diagnostic {
        Diagnostic::BadValue {
            verb: self.verb.name.clone(),
            place: name.to_owned(),
            expected: ty.expected().to_owned(),
            got: got.to_bstring(),
        }
    }
}

/// Why a definitions file was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("not a definitions file: {0}")]
    Kdl(String),
    #[error("{0}")]
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BindingError {
    #[error("the definitions bind {bound}, not {expected}")]
    Misbound { bound: String, expected: &'static str },
    #[error("the definitions bind no set; {expected} was expected")]
    Unbound { expected: &'static str },
    #[error("{0}")]
    Misaligned(String),
}

pub(crate) struct Binding<C> {
    definitions: Definitions,
    set: std::marker::PhantomData<fn() -> C>,
}

impl<C> Clone for Binding<C> {
    fn clone(&self) -> Self {
        Self { definitions: self.definitions.clone(), set: std::marker::PhantomData }
    }
}

impl<C: bind::Bound> Binding<C> {
    pub(crate) fn compiled_in(kdl: &str) -> Self {
        Definitions::compiled_in(kdl).bound().expect("checked by their test")
    }
}

/// Defines a function that returns the definitions in `$kdl`, parsed once
/// per process.
macro_rules! parsed_once {
    ($(#[$meta:meta])* $vis:vis fn $name:ident() -> $ty:ty = $kdl:expr;) => {
        $(#[$meta])*
        $vis fn $name() -> &'static $ty {
            static PARSED: std::sync::LazyLock<$ty> =
                std::sync::LazyLock::new(|| <$ty>::compiled_in($kdl));
            &PARSED
        }
    };
}
pub(crate) use parsed_once;

impl<C> std::ops::Deref for Binding<C> {
    type Target = Definitions;

    fn deref(&self) -> &Definitions {
        &self.definitions
    }
}

/// The error shown to the user for a line that could not be evaluated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Diagnostic {
    Unknown(BString),
    Usage(String),
    BadValue { verb: String, place: String, expected: String, got: BString },
    Exclusive { verb: String, quals: Vec<String> },
    Malformed { verb: String, what: BString },
    TooManyCalls { limit: usize },
    Stopped { verb: String, lines: usize },
    Partway { done: Box<Value>, why: Box<Diagnostic> },
}

impl Diagnostic {
    pub(crate) fn unknown(operation: &str) -> Self {
        Self::Unknown(operation.into())
    }

    pub(crate) fn after(self, done: Option<Value>) -> Self {
        match done {
            Some(done) => Self::Partway { done: Box::new(done), why: Box::new(self) },
            None => self,
        }
    }

    pub(crate) fn to_bstring(&self) -> BString {
        match self {
            Self::Unknown(word) => octets::between("*** Unknown command: ", word, ""),
            Self::Usage(usage) => format!("*** Usage: {usage}").into(),
            Self::BadValue { verb, place, expected, got } => {
                octets::between(&format!("*** {verb}: {place} takes {expected}, not \""), got, "\"")
            }
            Self::Exclusive { verb, quals } => {
                let named: Vec<String> = quals.iter().map(|q| format!("/{q}")).collect();
                format!("*** {verb}: only one of {}", named.join(", ")).into()
            }
            Self::Malformed { verb, what } => octets::between(&format!("*** {verb}: "), what, ""),
            Self::TooManyCalls { limit } => {
                format!("*** Stopped reading after {limit} calls").into()
            }
            Self::Stopped { verb, lines } => {
                format!("*** {verb} stopped after {lines} lines").into()
            }
            Self::Partway { done, why } => {
                bstr::concat([done.to_bstring(), why.to_bstring()]).into()
            }
        }
    }

    pub(crate) fn line(&self) -> BString {
        octets::between("", self.to_bstring(), "\n")
    }
}

impl Value {
    pub(crate) fn to_bstring(&self) -> BString {
        match self {
            Self::Int(n) => n.to_string().into(),
            Self::Word(text) | Self::Text(text) => text.clone(),
            Self::MsgList(selection) => selection.to_bstring(),
            Self::Numbers(numbers) => numbers.to_bstring(),
            Self::Area(area) => area.to_bstring(),
            Self::Station(id) => id.to_string().into(),
            Self::Date(DateSpec { year: Some(y), month, day }) => {
                format!("{y:04}{month:02}{day:02}").into()
            }
            Self::Date(DateSpec { year: None, month, day }) => format!("{month:02}{day:02}").into(),
            Self::Bool(true) => "yes".into(),
            Self::Bool(false) => "no".into(),
            Self::Command(name) => name.as_str().into(),
            Self::Parts(parts) => bstr::concat(parts.iter().map(|part| &part.text)).into(),
        }
    }

    /// The type this value is.
    pub(crate) fn ty(&self) -> ValueType {
        match self {
            Self::Int(_) => ValueType::Int,
            Self::Word(_) => ValueType::Word,
            Self::Text(_) | Self::Parts(_) => ValueType::Text,
            Self::Station(_) => ValueType::Station,
            Self::Date(_) => ValueType::Date,
            Self::MsgList(_) | Self::Numbers(_) => ValueType::MsgList,
            Self::Area(_) => ValueType::Area,
            Self::Bool(_) => ValueType::Bool,
            Self::Command(_) => ValueType::Command,
        }
    }

    /// Convert this value to `ty`.  An int becomes a message list of one
    /// message, and a word becomes text.  Any other value must already have
    /// that type.
    pub(crate) fn widen(self, ty: ValueType) -> Option<Self> {
        match (self, ty) {
            (Self::Int(n), ValueType::MsgList) => {
                let number = message::Number::new(u32::try_from(n).ok()?)?;
                Some(Self::Numbers(number.into()))
            }
            (Self::Word(s), ValueType::Text) => Some(Self::Text(s)),
            (value, ty) if value.ty() == ty => Some(value),
            _ => None,
        }
    }

    pub(crate) fn placed(self, current: &message::Area, user: &station::Callsign) -> Self {
        match self {
            Self::Numbers(numbers) => {
                Self::MsgList(message::Selection::Numbered(vec![numbers.placed(current, user)]))
            }
            Self::Parts(_) => Self::Text(self.to_bstring()),
            value => value,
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
            "area" => Self::Area,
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
            Self::Area => "area",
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
            Self::Area => "an area's name",
            Self::Bool => "yes or no",
            Self::Command => "a command",
        }
    }

    pub(crate) fn parse(self, text: impl AsRef<[u8]>) -> Option<Value> {
        let text = text.as_ref();
        Some(match self {
            Self::Int => Value::Int(octets::parse(text)?),
            Self::Word => Value::Word(text.into()),
            Self::Text => Value::Text(text.into()),
            Self::Station => Value::Station(octets::parse(text)?),
            Self::Date => Value::Date(date(std::str::from_utf8(text).ok()?)?),
            Self::MsgList => match text.strip_prefix(b"#") {
                Some(serial) => Value::MsgList(message::Selection::Serial(octets::parse(serial)?)),
                None => Value::Numbers(message::Numbers::parse(text).ok()?),
            },
            Self::Area => Value::Area(message::TypedArea::parse(text).ok()?),
            Self::Bool => Value::Bool(match &text.to_ascii_lowercase()[..] {
                b"yes" | b"true" | b"on" => true,
                b"no" | b"false" | b"off" => false,
                _ => return None,
            }),
            Self::Command => Value::Command(octets::parse::<String>(text)?.to_ascii_uppercase()),
        })
    }
}

impl Check {
    /// What this check requires beyond the type, as worded in a diagnostic,
    /// or `None` if it requires nothing.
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
                self.values.is_empty()
                    || self.values.iter().any(|v| v.as_bytes().eq_ignore_ascii_case(w))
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

/// Split a name at the `*` that marks its least truncation: `l*ist` is
/// `LIST` and 1.
pub(crate) fn truncated(name: &str) -> Option<(String, usize)> {
    let (head, tail) = name.split_once('*')?;
    let star = head.len();
    if star == 0 || tail.contains('*') {
        return None;
    }
    Some((name.replace('*', "").to_ascii_uppercase(), star))
}

/// Whether `word` is `name` or an accepted truncation of it.
fn answers(name: &str, least: usize, word: &[u8]) -> bool {
    word.len() >= least
        && word.len() <= name.len()
        && name.as_bytes().get(..word.len()).is_some_and(|head| head.eq_ignore_ascii_case(word))
}

/// The name with the part that may be left off in brackets: `L[IST]`.
fn bracketed(name: &str, least: usize) -> String {
    if least >= name.len() {
        name.to_owned()
    } else {
        format!("{}[{}]", &name[..least], &name[least..])
    }
}

/// Whether `name`, in any case, is a special form.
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

fn default_prop(node: &KdlNode) -> Option<BString> {
    match node.get("default")? {
        KdlValue::String(s) => Some(s.as_str().into()),
        KdlValue::Bool(true) => Some("yes".into()),
        KdlValue::Bool(false) => Some("no".into()),
        KdlValue::Null => None,
        other => Some(other.to_string().into()),
    }
}

/// The help text, from a `help="…"` property or a `help "…"` child.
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

fn spcvals_of(node: &KdlNode, command: &str, param: &str) -> Result<Vec<Spcval>, Error> {
    node.children()
        .map(KdlDocument::nodes)
        .unwrap_or_default()
        .iter()
        .filter(|c| c.name().value() == "spcval")
        .map(|c| match (c.get(0).and_then(KdlValue::as_string), c.get(1).and_then(KdlValue::as_string)) {
            (Some(word), Some(stands_for)) => {
                Ok(Spcval { word: word.to_owned(), stands_for: stands_for.to_owned() })
            }
            _ => Err(Error::Command(format!(
                "command {command}: parameter {param} has a spcval that is not a word and what it stands for"
            ))),
        })
        .collect()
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
    /// Whether `word` is this command's name or an accepted truncation of
    /// it.
    pub(crate) fn answers_to(&self, word: impl AsRef<[u8]>) -> bool {
        answers(&self.name, self.least, word.as_ref())
    }

    /// The name with the part that may be left off in brackets: `L[IST]`.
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

    /// Parse one node inside `args`: a param, a qual, or a constraint
    /// containing quals.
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
                let spcvals = spcvals_of(node, &self.name, &pname)?;
                self.params.push(Param {
                    help: help_of(node),
                    name: pname,
                    ty,
                    default: default_prop(node),
                    min,
                    max,
                    check,
                    spcvals,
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

    pub(crate) fn answers_to(&self, word: impl AsRef<[u8]>) -> bool {
        answers(&self.name, self.least, word.as_ref())
    }
}

impl Definitions {
    /// Parse definitions that are compiled into the program.  Panics if
    /// they are invalid: if a name has more than one `*` or is a special
    /// form, if two commands accept the same word, or if a repeating
    /// parameter is not the last one.
    pub(crate) fn compiled_in(kdl: &str) -> Self {
        Self::parse(kdl).expect("checked by their test")
    }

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

    /// Build definitions from these commands.  It is an error if two of
    /// them accept the same word.
    pub(crate) fn from_commands(commands: Vec<Command>) -> Result<Self, Error> {
        Self::from_parts(commands, Vec::new())
    }

    /// Build definitions from these commands and abbreviations.  It is an
    /// error if two of them accept the same word.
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

    pub(crate) fn bound<C: bind::Bound>(self) -> Result<Binding<C>, BindingError> {
        match self.binds() {
            Some(set) if set == C::NAME => {}
            Some(set) => {
                return Err(BindingError::Misbound { bound: set.to_owned(), expected: C::NAME });
            }
            None => return Err(BindingError::Unbound { expected: C::NAME }),
        }
        self.aligned_with(C::signatures()).map_err(BindingError::Misaligned)?;
        Ok(Binding { definitions: self, set: std::marker::PhantomData })
    }

    /// Check that these commands agree with `signatures`.  Every command
    /// must bind an operation in the set, and declare exactly the
    /// parameters and qualifiers that operation reads, with the same types
    /// and optionality.  Every operation must be bound by a command.
    pub(crate) fn aligned_with(&self, signatures: &[bind::Signature]) -> Result<(), String> {
        use bind::Reads;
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
    pub(crate) fn abbrev(&self, word: impl AsRef<[u8]>) -> Option<&Abbrev> {
        self.abbrevs.iter().find(|a| a.name.as_bytes().eq_ignore_ascii_case(word.as_ref()))
    }

    pub(crate) fn commands(&self) -> &[Command] {
        &self.commands
    }

    pub(crate) fn set_returns(&mut self, name: &str, returns: Option<ValueType>) {
        if let Some(command) = self.commands.iter_mut().find(|c| c.name == name) {
            command.returns = returns;
        }
    }

    /// The command that `word` names, in full or truncated.
    pub(crate) fn command(&self, word: impl AsRef<[u8]>) -> Option<&Command> {
        let word = word.as_ref();
        self.commands.iter().find(|c| c.answers_to(word))
    }

    /// Read `line` against these commands, accepting only literal values.
    /// A nested call is an error, because evaluating it needs the stack.
    pub(crate) fn resolve(&self, line: impl AsRef<[u8]>) -> Result<Invocation<'_>, Diagnostic> {
        use read::{Arg, Form, read};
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
                )
                .into(),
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
    fn named(&self, word: &BStr) -> Option<Named> {
        Self::abbrev(self, word)
            .cloned()
            .map(Named::Abbrev)
            .or_else(|| Self::command(self, word).cloned().map(Named::Command))
    }
}

/// A help entry contributed by a command parser.
///
/// Help is assembled dynamically from the stack: each parser contributes
/// entries for the commands it handles, grouped by category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HelpEntry {
    /// The command keyword (e.g., `"NODES"`).
    pub command: String,
    /// Short description (e.g., `"NET/ROM routing table"`).
    pub description: String,
    /// Category for grouping (e.g., `"NET/ROM"`).
    pub category: String,
}

#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;
