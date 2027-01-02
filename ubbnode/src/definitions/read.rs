// SPDX-License-Identifier: ISC

//! The reader, which parses a line into a tree and has no other effect.
//! The first word names a command, whose definition gives the type of each
//! argument, the `text` parameter that is taken unparsed, and the type that
//! a nested `[call]` must return.  A string literal is double-quoted, with
//! `\"` and `\\` inside it.  A literal bracket in a word is written
//! doubled, as `[[`.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use std::collections::BTreeMap;

use bstr::{BStr, BString, ByteSlice};
use winnow::ascii::multispace0;
use winnow::combinator::{alt, delimited, opt, peek, preceded, repeat, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{any, none_of, one_of, rest, take_while};

use urf_mail::octets;

use super::{Abbrev, Check, Command, Diagnostic, Param, Qual, Value, ValueType};

/// Where a word is looked up: one definitions file, or all of those on a
/// stack.  A word names a command, in full or truncated, or an
/// abbreviation, which is matched whole.
pub(crate) trait Defined {
    fn named(&self, word: &BStr) -> Option<Named>;
}

/// What a word names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Named {
    Command(Command),
    Abbrev(Abbrev),
}

/// A form as read.  It is either a call bound to its command, or a call
/// whose first piece is itself a call that must return a command.  In the
/// second case the other pieces are bound after the first is evaluated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Form {
    Call(Box<Call>),
    Computed(Computed),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Computed {
    pub operator: Box<Form>,
    pub pieces: BString,
}

impl Form {
    /// The name used for the form in a diagnostic.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Call(call) => call.verb.name.clone(),
            Self::Computed(computed) => {
                format!("[{}]", computed.operator.name().to_ascii_lowercase())
            }
        }
    }

    /// The type a bound call returns.  A computed form's type is not known
    /// until it is evaluated.
    pub(crate) fn returns(&self) -> Option<ValueType> {
        match self {
            Self::Call(call) => call.verb.returns,
            Self::Computed(_) => None,
        }
    }
}

/// A call as read: the command it names, its positional arguments and its
/// qualifiers.  Each argument is either a value of its declared type or a
/// nested call that has yet to be evaluated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Call {
    pub verb: Command,
    pub params: Vec<Arg>,
    pub quals: BTreeMap<String, Arg>,
    pub given: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Arg {
    Value(Value),
    Call(Box<Form>),
    /// A call whose value is converted to the type expected in its place:
    /// an int to a list of one message, or a word to text.
    Widened(Box<Form>, ValueType),
}

/// A piece of a line.  Whitespace ends a piece, and so do a bracket and the
/// start of a string or a qualifier.  `[` and `]` enclose a nested call.  A
/// qualifier is `/name`, or `/name=` with its value as the next piece.  A
/// string is double-quoted.  Anything else is a word, in which `[[` after
/// the first character stands for a bracket.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Open,
    Close,
    Quoted(BString),
    Qual(BString),
    Word(BString),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Unread {
    Unterminated,
    Unreadable(BString),
}

const SEPARATORS: [u8; 8] = *b" \t\r\n[]\"/";

fn quoted(input: &mut &[u8]) -> ModalResult<BString> {
    let inside = alt((preceded(b'\\', any), none_of(*b"\"\\")));
    delimited(b'"', repeat(0.., inside), b'"')
        .map(|octets: Vec<u8>| octets.into())
        .parse_next(input)
}

fn qual(input: &mut &[u8]) -> ModalResult<BString> {
    preceded(
        b'/',
        (
            one_of(|c: u8| c.is_ascii_alphabetic()),
            take_while(0.., |c: u8| c.is_ascii_alphanumeric() || c == b'*'),
            opt(b'='),
        )
            .take(),
    )
    .map(BString::from)
    .parse_next(input)
}

fn has_a_number(text: &[u8]) -> bool {
    let word = text.split(|c| b" \t\r\n[]\"=".contains(c)).next().unwrap_or_default();
    word.split(|c| *c == b'/').skip(1).any(|part| part.first().is_some_and(u8::is_ascii_digit))
}

fn word(input: &mut &[u8]) -> ModalResult<BString> {
    let from_the_root = terminated(b'/', peek(rest.verify(has_a_number)));
    let first = alt((none_of(SEPARATORS), from_the_root)).parse_next(input)?;
    let within = preceded(peek(rest.verify(has_a_number)), b'/');
    repeat(0.., alt((b"[[".value(b'['), none_of(SEPARATORS), within)))
        .fold(
            move || BString::from([first]),
            |mut word, octet| {
                word.push(octet);
                word
            },
        )
        .parse_next(input)
}

fn piece(input: &mut &[u8]) -> Result<Option<Piece>, Unread> {
    let _ = multispace0::<_, ContextError>.parse_next(input);
    if input.is_empty() {
        return Ok(None);
    }
    let unread = *input;
    let parsed = alt((
        b'['.value(Piece::Open),
        b']'.value(Piece::Close),
        quoted.map(Piece::Quoted),
        word.map(Piece::Word),
        qual.map(Piece::Qual),
    ))
    .parse_next(input);
    match parsed {
        Ok(piece) => Ok(Some(piece)),
        Err(_) if unread.starts_with(b"\"") => Err(Unread::Unterminated),
        Err(_) => {
            let chunk = unread.split(u8::is_ascii_whitespace).next().unwrap_or_default();
            Err(Unread::Unreadable(chunk.into()))
        }
    }
}

const CALL_LIMIT: usize = 64;

struct Reader<'a> {
    defined: &'a dyn Defined,
    calls: usize,
}

impl Reader<'_> {
    fn count(&mut self, calls: usize) -> Result<(), Diagnostic> {
        self.calls += calls;
        if self.calls > CALL_LIMIT {
            return Err(Diagnostic::TooManyCalls { limit: CALL_LIMIT });
        }
        Ok(())
    }
}

/// Read `line`, and any calls nested in it, as a form.
pub(crate) fn read(line: impl AsRef<[u8]>, defined: &dyn Defined) -> Result<Form, Diagnostic> {
    let mut input = line.as_ref();
    read_form(&mut input, &mut Reader { defined, calls: 0 }, false, None)
}

fn malformed(verb: &str, what: impl Into<BString>) -> Diagnostic {
    Diagnostic::Malformed { verb: verb.to_owned(), what: what.into() }
}

/// The next piece of the input, or a diagnostic if it cannot be read.
fn next_piece(input: &mut &[u8], verb: &str) -> Result<Option<Piece>, Diagnostic> {
    piece(input).map_err(|unread| match unread {
        Unread::Unterminated => malformed(verb, "a \" without its \""),
        Unread::Unreadable(chunk) => {
            malformed(verb, octets::between("cannot read \"", chunk, "\""))
        }
    })
}

fn area_name(input: &mut &[u8]) -> ModalResult<BString> {
    let in_a_name = |c: u8| c == b'/' || !SEPARATORS.contains(&c);
    preceded(multispace0, take_while(1.., in_a_name)).map(BString::from).parse_next(input)
}

fn next_piece_for(
    param: Option<&Param>,
    input: &mut &[u8],
    verb: &str,
) -> Result<Option<Piece>, Diagnostic> {
    if param.is_some_and(|param| param.ty == ValueType::Area)
        && let Ok(name) = area_name(input)
    {
        return Ok(Some(Piece::Word(name)));
    }
    next_piece(input, verb)
}

/// The rest of the call, unparsed: up to the end of the line, or for a
/// nested call up to the `]` that closes it, with any brackets inside it
/// balanced.  Advances the input past it.
fn raw_rest(input: &mut &[u8], nested: bool, verb: &str) -> Result<BString, Diagnostic> {
    let rest = input.trim_ascii_start();
    if !nested {
        *input = b"";
        return Ok(rest.trim_ascii_end().into());
    }
    let mut depth = 0usize;
    for (i, c) in rest.iter().enumerate() {
        match c {
            b'[' => depth += 1,
            b']' if depth == 0 => {
                *input = &rest[i + 1..];
                return Ok(rest[..i].trim_ascii_end().into());
            }
            b']' => depth -= 1,
            _ => {}
        }
    }
    Err(malformed(verb, "a [ without its ]"))
}

/// An argument as read: a literal or a nested form.
enum Read {
    Literal(BString),
    Call(Box<Form>),
}

/// Check an argument against the type expected in its place.  A literal is
/// parsed as that type and must satisfy `check`, and a call must return
/// that type or one that can be converted to it.
fn typed(
    read: Read,
    ty: ValueType,
    check: &Check,
    verb: &Command,
    place: &str,
) -> Result<Arg, Diagnostic> {
    let bad = |expected: String, got: BString| Diagnostic::BadValue {
        verb: verb.name.clone(),
        place: place.to_owned(),
        expected,
        got,
    };
    match read {
        Read::Literal(text) => {
            let value = ty.parse(&text);
            let value = value.ok_or_else(|| bad(ty.expected().to_owned(), text.clone()))?;
            if !check.holds(&value) {
                return Err(bad(check.expected().unwrap_or_default(), text));
            }
            Ok(Arg::Value(value))
        }
        Read::Call(form) => match &*form {
            Form::Computed(_) => Ok(match ty {
                ValueType::MsgList | ValueType::Text => Arg::Widened(form, ty),
                _ => Arg::Call(form),
            }),
            Form::Call(call) => {
                let gives = call.verb.returns;
                let widens = (gives == Some(ValueType::Int) && ty == ValueType::MsgList)
                    || (gives == Some(ValueType::Word) && ty == ValueType::Text);
                if widens {
                    return Ok(Arg::Widened(form, ty));
                }
                if gives == Some(ty) {
                    Ok(Arg::Call(form))
                } else {
                    Err(bad(
                        ty.expected().to_owned(),
                        format!("[{}]", call.verb.name.to_ascii_lowercase()).into(),
                    ))
                }
            }
        },
    }
}

/// Read a default in the same way as a value on the line.
fn default(
    text: &[u8],
    ty: ValueType,
    check: &Check,
    verb: &Command,
    place: &str,
    reader: &mut Reader<'_>,
) -> Result<Arg, Diagnostic> {
    let read = if let Some(mut inner) = text.strip_prefix(b"[") {
        Read::Call(Box::new(read_form(&mut inner, reader, true, None)?))
    } else {
        Read::Literal(text.into())
    };
    typed(read, ty, check, verb, place)
}

/// Read `piece` as an argument.  An opening bracket starts a nested call,
/// which is read to its end.
fn read_arg(
    piece: Piece,
    input: &mut &[u8],
    reader: &mut Reader<'_>,
    verb: &str,
) -> Result<Read, Diagnostic> {
    match piece {
        Piece::Word(w) | Piece::Quoted(w) => Ok(Read::Literal(w)),
        Piece::Open => read_form(input, reader, true, None)
            .map(|f| Read::Call(Box::new(f)))
            .map_err(|e| match e {
                Diagnostic::Malformed { what, .. } if what == "a [ without its ]" => {
                    malformed(verb, what)
                }
                other => other,
            }),
        Piece::Close => Err(malformed(verb, "a ] without its [")),
        Piece::Qual(_) => Err(malformed(verb, "a qualifier where a value is needed")),
    }
}

fn read_form(
    input: &mut &[u8],
    reader: &mut Reader<'_>,
    nested: bool,
    expanded: Option<&str>,
) -> Result<Form, Diagnostic> {
    reader.count(1)?;
    match next_piece(input, "")? {
        Some(Piece::Word(word)) => read_call(word, input, reader, nested, expanded),
        Some(Piece::Open) => {
            let operator = read_form(input, reader, true, None)?;
            if let Form::Call(call) = &operator
                && call.verb.returns != Some(ValueType::Command)
            {
                return Err(malformed(
                    &format!("[{}]", call.verb.name.to_ascii_lowercase()),
                    format!(
                        "gives {}, not a command",
                        call.verb.returns.map_or("nothing", ValueType::expected)
                    ),
                ));
            }
            let pieces = raw_rest(input, nested, &operator.name())?;
            reader.count(pieces.iter().filter(|octet| **octet == b'[').count())?;
            Ok(Form::Computed(Computed { operator: Box::new(operator), pieces }))
        }
        Some(Piece::Close) | None if nested => Err(malformed("", "a [ with no command in it")),
        None => Err(Diagnostic::Unknown(BString::default())),
        Some(other) => Err(Diagnostic::Unknown(shown(&other))),
    }
}

fn verb_named(
    word: BString,
    input: &mut &[u8],
    reader: &mut Reader<'_>,
    nested: bool,
    expanded: Option<&str>,
) -> Result<Result<Command, Form>, Diagnostic> {
    match reader.defined.named(word.as_bstr()) {
        Some(Named::Command(verb)) => Ok(Ok(verb)),
        Some(Named::Abbrev(_)) if let Some(typed) = expanded => {
            Err(malformed(typed, "an abbreviation of an abbreviation"))
        }
        Some(Named::Abbrev(Abbrev { name, expansion })) => {
            let spliced = [expansion.as_bytes(), b" ", input].concat();
            let mut inner = &spliced[..];
            let form = read_form(&mut inner, reader, nested, Some(&name))?;
            let consumed = spliced.len() - inner.len();
            *input = &input[consumed.saturating_sub(expansion.len() + 1)..];
            Ok(Err(form))
        }
        None => Err(Diagnostic::Unknown(word)),
    }
}

fn value_after_sign(
    input: &mut &[u8],
    reader: &mut Reader<'_>,
    verb: &Command,
    qual: &Qual,
) -> Result<(Read, Option<Piece>), Diagnostic> {
    match next_piece(input, &verb.name)? {
        next @ (None | Some(Piece::Qual(_) | Piece::Close)) if qual.optional => {
            Ok((Read::Literal(BString::default()), next))
        }
        Some(piece) => Ok((read_arg(piece, input, reader, &verb.name)?, None)),
        None => Err(Diagnostic::Usage(verb.usage())),
    }
}

fn read_qual(
    spelled: &[u8],
    input: &mut &[u8],
    reader: &mut Reader<'_>,
    verb: &Command,
    quals: &mut BTreeMap<String, Arg>,
    given: &mut Vec<String>,
) -> Result<Option<Piece>, Diagnostic> {
    let usage = || Diagnostic::Usage(verb.usage());
    let (qname, has_value) = match spelled.strip_suffix(b"=") {
        Some(n) => (n, true),
        None => (spelled, false),
    };
    let (qual, negated) = if let Some(q) = verb.quals.iter().find(|q| q.answers_to(qname)) {
        (q, false)
    } else {
        let rest = qname
            .split_at_checked(2)
            .filter(|(no, _)| no.eq_ignore_ascii_case(b"no"))
            .map(|(_, rest)| rest)
            .ok_or_else(usage)?;
        let q = verb
            .quals
            .iter()
            .find(|q| q.ty == ValueType::Bool && q.answers_to(rest))
            .ok_or_else(usage)?;
        (q, true)
    };
    let place = format!("/{}", qual.name);
    let mut waiting = None;
    let value = match (qual.ty, has_value, negated) {
        (_, true, true) => return Err(usage()),
        (ValueType::Bool, false, negated) => Some(Arg::Value(Value::Bool(!negated))),
        (_, false, false) if qual.ty != ValueType::Bool => match next_piece(input, &verb.name)? {
            Some(piece) if !matches!(piece, Piece::Qual(_) | Piece::Close) => {
                let read = read_arg(piece, input, reader, &verb.name)?;
                Some(typed(read, qual.ty, &qual.check, verb, &place)?)
            }
            other => {
                if !qual.optional {
                    return Err(usage());
                }
                waiting = other;
                None
            }
        },
        (ty, _, _) => {
            let (read, next) = value_after_sign(input, reader, verb, qual)?;
            waiting = next;
            Some(typed(read, ty, &qual.check, verb, &place)?)
        }
    };
    if let Some(value) = value {
        quals.insert(qual.name.clone(), value);
    }
    given.push(qual.name.clone());
    Ok(waiting)
}

fn read_call(
    word: BString,
    input: &mut &[u8],
    reader: &mut Reader<'_>,
    nested: bool,
    expanded: Option<&str>,
) -> Result<Form, Diagnostic> {
    let verb = match verb_named(word, input, reader, nested, expanded)? {
        Ok(verb) => verb,
        Err(expanded) => return Ok(expanded),
    };
    let usage = || Diagnostic::Usage(verb.usage());
    let mut params: Vec<Arg> = Vec::new();
    let mut quals: BTreeMap<String, Arg> = BTreeMap::new();
    let mut given: Vec<String> = Vec::new();
    let mut waiting: Option<Piece> = None;
    let mut next = 0;
    let mut taken = 0;
    loop {
        // A text parameter takes the rest of the call as it was typed.
        if let Some(param) = verb.params.get(next)
            && param.ty == ValueType::Text
        {
            let text = raw_rest(input, nested, &verb.name)?;
            if text.is_empty() {
                match &param.default {
                    Some(d) => params.push(Arg::Value(Value::Text(d.clone()))),
                    None if param.min == 0 => {}
                    None => return Err(usage()),
                }
            } else {
                params.push(Arg::Value(Value::Text(text)));
            }
            next += 1;
            taken = 0;
            break;
        }
        let piece = match waiting.take() {
            Some(piece) => piece,
            None => {
                if let Some(piece) = next_piece_for(verb.params.get(next), input, &verb.name)? {
                    piece
                } else {
                    if nested {
                        return Err(malformed(&verb.name, "a [ without its ]"));
                    }
                    break;
                }
            }
        };
        if piece == Piece::Close {
            if nested {
                break;
            }
            return Err(malformed(&verb.name, "a ] without its ["));
        }
        if let Piece::Qual(spelled) = piece {
            waiting = read_qual(&spelled, input, reader, &verb, &mut quals, &mut given)?;
            continue;
        }
        let Some(param) = verb.params.get(next) else {
            return Err(usage());
        };
        let read = read_arg(piece, input, reader, &verb.name)?;
        params.push(in_place(read, param, &verb, reader)?);
        taken += 1;
        if taken >= param.max {
            next += 1;
            taken = 0;
        }
    }
    if taken > 0 {
        if taken < verb.params[next].min {
            return Err(usage());
        }
        next += 1;
    }
    settled(verb, params, quals, given, next, reader)
}

fn in_place(
    read: Read,
    param: &Param,
    verb: &Command,
    reader: &mut Reader<'_>,
) -> Result<Arg, Diagnostic> {
    match &read {
        Read::Literal(word) if let Some(stands_for) = param.stands_for(word.as_bstr()) => {
            default(stands_for.as_bytes(), param.ty, &param.check, verb, &param.name, reader)
        }
        _ => typed(read, param.ty, &param.check, verb, &param.name),
    }
}

fn settled(
    verb: Command,
    mut params: Vec<Arg>,
    mut quals: BTreeMap<String, Arg>,
    given: Vec<String>,
    next: usize,
    reader: &mut Reader<'_>,
) -> Result<Form, Diagnostic> {
    let usage = || Diagnostic::Usage(verb.usage());
    for param in &verb.params[next.min(verb.params.len())..] {
        match &param.default {
            Some(d) => {
                params.push(default(d, param.ty, &param.check, &verb, &param.name, reader)?);
            }
            None if param.min == 0 => {}
            None => return Err(usage()),
        }
    }
    // At most one qualifier of an exclusive group may be given.  When one
    // is, the others do not take their defaults.
    let mut settled: Vec<String> = Vec::new();
    for group in &verb.exclusive {
        let chosen: Vec<&String> = group.iter().filter(|q| given.contains(q)).collect();
        if chosen.len() > 1 {
            return Err(Diagnostic::Exclusive { verb: verb.name.clone(), quals: group.clone() });
        }
        if chosen.len() == 1 {
            settled.extend(group.iter().filter(|q| !given.contains(q)).cloned());
        }
    }
    for qual in &verb.quals {
        if quals.contains_key(&qual.name) {
            continue;
        }
        if settled.contains(&qual.name) {
            if qual.ty == ValueType::Bool {
                quals.insert(qual.name.clone(), Arg::Value(Value::Bool(false)));
            }
            continue;
        }
        if qual.ty == ValueType::Bool && qual.default.is_none() {
            quals.insert(qual.name.clone(), Arg::Value(Value::Bool(false)));
            continue;
        }
        if let Some(d) = &qual.default {
            let place = format!("/{}", qual.name);
            quals.insert(
                qual.name.clone(),
                default(d, qual.ty, &qual.check, &verb, &place, reader)?,
            );
        }
    }
    Ok(Form::Call(Box::new(Call { verb, params, quals, given })))
}

fn shown(piece: &Piece) -> BString {
    match piece {
        Piece::Open => "[".into(),
        Piece::Close => "]".into(),
        Piece::Quoted(text) => octets::between("\"", text, "\""),
        Piece::Qual(name) => octets::between("/", name, ""),
        Piece::Word(word) => word.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::DateSpec;
    use crate::definitions::Definitions;
    use urf::station;
    use urf_mail::message;

    const COMMANDS: &str = r#"
command "l*ist" category="Mail" help="List" returns="msglist" {
    args {
        param "range" type="msglist" default="[new]"
        qual "fr*om" type="station"
        qual "si*nce" type="date"
    }
}
command "n*ew" category="Mail" help="New" returns="msglist"
command "m*e" category="Info" help="Me" returns="station"
command "v*ersion" category="Info" help="Version" returns="word"
command "s*end" category="Mail" help="Send" {
    args {
        param "to" type="station"
        param "subject" type="text"
    }
}
command "b*ye" category="Session" help="Bye"
command "p*ick" category="Info" help="Pick" returns="command" {
    args {
        param "which" type="word"
    }
}
command "c*ount" category="Mail" help="Count" returns="int"
command "e*cho" category="Info" help="Echo" returns="word" {
    args {
        param "w" type="word"
    }
}
command "g*o" category="Mail" help="Go" returns="msglist" {
    args {
        param "place" type="area"
        qual "q*uiet" type="bool"
    }
}
abbrev "SK" "send k1abc"
abbrev "LN" "list [new]"
abbrev "SS" "SK"
"#;

    fn rd(line: &str, t: &Definitions) -> Result<Call, Diagnostic> {
        read(line, t).map(|form| match form {
            Form::Call(call) => *call,
            computed => panic!("{}", computed.name()),
        })
    }

    fn bound(arg: &Arg) -> &Call {
        match arg {
            Arg::Call(form) | Arg::Widened(form, _) => match &**form {
                Form::Call(call) => call,
                computed => panic!("{}", computed.name()),
            },
            Arg::Value(value) => panic!("{value:?}"),
        }
    }

    fn commands() -> Definitions {
        Definitions::parse(COMMANDS).unwrap()
    }

    fn call(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    #[test]
    fn a_piece_is_a_bracket_a_string_a_qualifier_or_a_word() {
        let mut input = &b"  [ \"a \\\"quoted\\\" one\" /fr*om= wo[[rd ]"[..];
        assert_eq!(piece(&mut input), Ok(Some(Piece::Open)));
        assert_eq!(piece(&mut input), Ok(Some(Piece::Quoted("a \"quoted\" one".into()))));
        assert_eq!(piece(&mut input), Ok(Some(Piece::Qual("fr*om=".into()))));
        assert_eq!(piece(&mut input), Ok(Some(Piece::Word("wo[rd".into()))));
        assert_eq!(piece(&mut input), Ok(Some(Piece::Close)));
        assert_eq!(piece(&mut input), Ok(None));
        assert_eq!(input, b"");
    }

    #[test]
    fn what_no_piece_reads_is_named() {
        assert_eq!(piece(&mut &b"\"open ended"[..]), Err(Unread::Unterminated));
        assert_eq!(piece(&mut &b"/1st word"[..]), Err(Unread::Unreadable("/1st".into())));
        let mut input = &b"ok \"open"[..];
        assert_eq!(piece(&mut input), Ok(Some(Piece::Word("ok".into()))));
        assert_eq!(piece(&mut input), Err(Unread::Unterminated));
    }
    #[test]
    fn an_abbreviation_stands_for_the_start_of_a_call() {
        let t = commands();
        let sent = rd("sk hi there", &t).unwrap();
        assert_eq!(sent.verb.name, "SEND");
        assert_eq!(
            sent.params,
            vec![
                Arg::Value(Value::Station(call("K1ABC"))),
                Arg::Value(Value::Text("hi there".into()))
            ]
        );
        let listed = rd("LN /from=[me]", &t).unwrap();
        assert_eq!(listed.verb.name, "LIST");
        let range = bound(&listed.params[0]);
        assert_eq!(range.verb.name, "NEW");
        let from = bound(&listed.quals["FROM"]);
        assert_eq!(from.verb.name, "ME");
        let nested = rd("list [ln] /since=0901", &t).unwrap();
        let inner = bound(&nested.params[0]);
        assert_eq!(inner.verb.name, "LIST");
        let new = bound(&inner.params[0]);
        assert_eq!(new.verb.name, "NEW");
        assert_eq!(
            nested.quals["SINCE"],
            Arg::Value(Value::Date(DateSpec { year: None, month: 9, day: 1 })),
            "the line goes on after the expanded call"
        );
        assert_eq!(
            rd("ss hi", &t).unwrap_err().to_bstring(),
            "*** SS: an abbreviation of an abbreviation"
        );
        assert_eq!(rd("sk", &t).unwrap_err().to_bstring(), "*** Usage: S[END] to subject");
    }

    #[test]
    fn a_spcval_word_stands_for_its_text_in_its_place_and_nowhere_else() {
        let t = Definitions::parse(
            r#"
command "k*ill" help="Kill" { args { param "which" type="msglist" } }
command "uh" help="Unhold" { args { param "which" type="msglist" max=16 { spcval "all" "[status H]" } } }
command "status" help="By status" returns="msglist" { args { param "s" type="word" } }
"#,
        )
        .unwrap();
        let all = rd("UH ALL", &t).unwrap();
        assert_eq!(all.params.len(), 1);
        let held = bound(&all.params[0]);
        assert_eq!(held.verb.name, "STATUS");
        assert_eq!(held.params, vec![Arg::Value(Value::Word("H".into()))]);
        assert_eq!(bound(&rd("uh all", &t).unwrap().params[0]).verb.name, "STATUS");
        let mixed = rd("UH 3 ALL", &t).unwrap();
        assert_eq!(
            mixed.params[0],
            Arg::Value(Value::Numbers(message::Numbers::parse("3").unwrap()))
        );
        assert_eq!(bound(&mixed.params[1]).verb.name, "STATUS");
        assert_eq!(
            rd("UH ALLX", &t).unwrap_err().to_bstring(),
            "*** UH: which takes a message list, not \"ALLX\"",
            "only the whole word"
        );
        assert_eq!(
            rd("K ALL", &t).unwrap_err().to_bstring(),
            "*** KILL: which takes a message list, not \"ALL\"",
            "a word stands for something only where its parameter says so"
        );
    }

    #[test]
    fn an_optional_text_parameter_may_be_absent() {
        let t = Definitions::parse(
            "command \"n*ote\" help=\"Note\" { args { param \"text\" type=\"text\" min=0 } }",
        )
        .unwrap();
        assert_eq!(rd("note", &t).unwrap().params, vec![]);
        assert_eq!(
            rd("note a [b] c", &t).unwrap().params,
            vec![Arg::Value(Value::Text("a [b] c".into()))]
        );
    }

    #[test]
    fn a_first_piece_may_be_a_call_that_gives_a_command() {
        let t = commands();
        let Form::Computed(computed) = read("[pick list] /from=[me]", &t).unwrap() else {
            panic!("computed")
        };
        let Form::Call(operator) = &*computed.operator else { panic!("a call") };
        assert_eq!(operator.verb.name, "PICK");
        assert_eq!(operator.params, vec![Arg::Value(Value::Word("list".into()))]);
        assert_eq!(computed.pieces, "/from=[me]");
        let nested = rd("list [[pick new]] /since=0901", &t).unwrap();
        let Arg::Widened(form, ValueType::MsgList) = &nested.params[0] else {
            panic!("a computed form in a msglist place is widened")
        };
        let Form::Computed(inner) = &**form else { panic!("computed") };
        assert_eq!(
            (inner.operator.name(), &inner.pieces),
            ("PICK".to_owned(), &BString::default())
        );
        assert_eq!(
            nested.quals["SINCE"],
            Arg::Value(Value::Date(DateSpec { year: None, month: 9, day: 1 }))
        );
        let twice = read("[[pick pick] list] x", &t).unwrap();
        assert_eq!(twice.name(), "[[pick]]");
        assert_eq!(twice.returns(), None);
        assert_eq!(
            read("[version] x", &t).unwrap_err().to_bstring(),
            "*** [version]: gives a word, not a command"
        );
        assert_eq!(
            read("[bye]", &t).unwrap_err().to_bstring(),
            "*** [bye]: gives nothing, not a command"
        );
        assert_eq!(read("[pick list", &t).unwrap_err().to_bstring(), "*** PICK: a [ without its ]");
    }

    #[test]
    fn a_line_of_thousands_of_brackets_is_not_read_to_its_end() {
        let t = commands();
        assert_eq!(
            read("[".repeat(4000), &t).unwrap_err().to_bstring(),
            "*** Stopped reading after 64 calls"
        );
        let text = "[".repeat(4000);
        assert_eq!(
            rd(&format!("send k1abc {text}"), &t).unwrap().params[1],
            Arg::Value(Value::Text(text.into())),
            "a bracket in text calls nothing"
        );
    }

    #[test]
    fn the_calls_among_the_pieces_of_a_computed_form_are_counted() {
        let t = commands();
        let nested = |n| format!("list {}{}", "[[pick list] ".repeat(n), "]".repeat(n));
        assert!(read(nested(20), &t).is_ok());
        assert_eq!(
            read(nested(40), &t).unwrap_err().to_bstring(),
            "*** Stopped reading after 64 calls"
        );
    }

    #[test]
    fn a_call_in_a_wider_place_is_a_widened_node() {
        let t = commands();
        let counted = rd("list [count]", &t).unwrap();
        assert!(matches!(counted.params[0], Arg::Widened(_, ValueType::MsgList)), "int to msglist");
        assert_eq!(bound(&counted.params[0]).verb.name, "COUNT");
        let exact = rd("list [new]", &t).unwrap();
        assert!(matches!(exact.params[0], Arg::Call(_)), "msglist to msglist is not widened");
        assert_eq!(
            rd("list [version]", &t).unwrap_err().to_bstring(),
            "*** LIST: range takes a message list, not \"[version]\""
        );
    }

    #[test]
    fn a_nested_call_is_read_as_a_call_and_a_literal_as_its_value() {
        let t = commands();
        let got = rd("list [new] /from=[me] /since=0901", &t).unwrap();
        assert_eq!(got.verb.name, "LIST");
        let range = bound(&got.params[0]);
        assert_eq!((range.verb.name.as_str(), range.params.len()), ("NEW", 0));
        let from = bound(&got.quals["FROM"]);
        assert_eq!(from.verb.name, "ME");
        assert_eq!(
            got.quals["SINCE"],
            Arg::Value(Value::Date(DateSpec { year: None, month: 9, day: 1 }))
        );
        let tight = rd("list /since=[new]/from=[me]", &t).unwrap_err();
        assert_eq!(
            tight.to_bstring(),
            "*** LIST: /SINCE takes a date, MMDD or YYYYMMDD, not \"[new]\""
        );
        let tight = rd("list/from=[me]", &t).unwrap();
        assert_eq!(tight.verb.name, "LIST");
        assert_eq!(bound(&tight.quals["FROM"]).verb.name, "ME");
    }

    #[test]
    fn a_slash_ends_a_word_and_starts_a_qualifier_wherever_it_falls() {
        let t = commands();
        let spaced = rd("list [new] /from=k1abc", &t).unwrap();
        for tight in ["list [new]/from=k1abc", "list/from=k1abc [new]"] {
            let got = rd(tight, &t).unwrap();
            assert_eq!(got.verb.name, spaced.verb.name);
            assert_eq!(got.quals, spaced.quals, "{tight}");
        }
        let quoted = rd(r#"echo "a/b""#, &t).unwrap();
        assert_eq!(quoted.params[0], Arg::Value(Value::Word("a/b".into())));
        let sent = rd("send k1abc 145.090/144.390 tonight", &t).unwrap();
        assert_eq!(sent.params[1], Arg::Value(Value::Text("145.090/144.390 tonight".into())));
    }

    #[test]
    fn a_slash_of_a_messages_name_is_part_of_the_word() {
        let t = commands();
        for typed in ["WX/3", "WX/1-5", "/WX/3", "N7LEM/SENT/3,7", "/N7LEM/SENT/3"] {
            let got = rd(&format!("list {typed}/from=k1abc"), &t).unwrap();
            assert_eq!(
                got.params,
                vec![Arg::Value(Value::Numbers(message::Numbers::parse(typed).unwrap()))]
            );
            assert_eq!(got.quals["FROM"], Arg::Value(Value::Station(call("K1ABC"))));
        }
        assert_eq!(
            rd("list /3", &t).unwrap_err().to_bstring(),
            "*** LIST: cannot read \"/3\"",
            "no area has an empty name"
        );
        assert_eq!(
            rd("list WX/", &t).unwrap_err().to_bstring(),
            "*** LIST: range takes a message list, not \"WX\""
        );
    }

    #[test]
    fn an_area_is_read_with_every_slash_of_its_name() {
        let t = commands();
        for typed in ["WX", "/WX", "n7lem/sent", "/N7LEM/SENT", "SENT"] {
            let place = vec![Arg::Value(Value::Area(message::TypedArea::parse(typed).unwrap()))];
            assert_eq!(rd(&format!("go {typed}"), &t).unwrap().params, place, "{typed}");
            let quoted = rd(&format!("go \"{typed}\""), &t).unwrap();
            assert_eq!(quoted.params, place, "{typed}");
            let nested = rd(&format!("list [go {typed}]"), &t).unwrap();
            assert_eq!(bound(&nested.params[0]).params, place, "{typed}");
            let quiet = rd(&format!("go {typed} /quiet"), &t).unwrap();
            assert_eq!(quiet.params, place, "{typed}");
            assert_eq!(quiet.quals["QUIET"], Arg::Value(Value::Bool(true)));
        }
        assert_eq!(
            rd("go WX/", &t).unwrap_err().to_bstring(),
            "*** GO: place takes an area's name, not \"WX/\""
        );
        assert_eq!(rd("go", &t).unwrap_err().to_bstring(), "*** Usage: G[O] place [/Q[UIET]]");
    }

    #[test]
    fn a_default_is_read_like_anything_typed_and_may_be_a_call() {
        let t = commands();
        let got = rd("list", &t).unwrap();
        let range = bound(&got.params[0]);
        assert_eq!(range.verb.name, "NEW");
        assert!(got.quals.is_empty());
    }

    #[test]
    fn text_is_raw_and_a_string_holds_its_escapes_and_a_word_its_doubled_brackets() {
        let t = commands();
        let sent = rd("send k1abc hi [me] there ", &t).unwrap();
        assert_eq!(
            sent.params,
            vec![
                Arg::Value(Value::Station(call("K1ABC"))),
                Arg::Value(Value::Text("hi [me] there".into()))
            ]
        );
        let quoted = rd("echo \"[1]\"", &t).unwrap();
        assert_eq!(quoted.params[0], Arg::Value(Value::Word("[1]".into())));
        let from = rd("list /from=\"k1abc\"", &t).unwrap();
        assert_eq!(from.quals["FROM"], Arg::Value(Value::Station(call("K1ABC"))));
        let escaped = rd(r#"echo "a \" b \\ c""#, &t).unwrap();
        assert_eq!(escaped.params[0], Arg::Value(Value::Word("a \" b \\ c".into())));
        let doubled = rd("echo 1[[2", &t).unwrap();
        assert_eq!(doubled.params[0], Arg::Value(Value::Word("1[2".into())));
        for typed in ["42", "1-3,7"] {
            assert_eq!(
                rd(&format!("list {typed}"), &t).unwrap().params[0],
                Arg::Value(Value::Numbers(message::Numbers::parse(typed).unwrap())),
                "{typed}"
            );
        }
        assert_eq!(
            rd("list x", &t).unwrap_err().to_bstring(),
            "*** LIST: range takes a message list, not \"x\""
        );
    }

    #[test]
    fn what_a_call_gives_must_be_what_its_place_takes() {
        let t = commands();
        assert_eq!(
            rd("list [version]", &t).unwrap_err().to_bstring(),
            "*** LIST: range takes a message list, not \"[version]\""
        );
        assert_eq!(
            rd("list /from=[list]", &t).unwrap_err().to_bstring(),
            "*** LIST: /FROM takes a station ID, not \"[list]\""
        );
        assert_eq!(
            rd("list [bye]", &t).unwrap_err().to_bstring(),
            "*** LIST: range takes a message list, not \"[bye]\""
        );
        assert_eq!(rd("list [zz]", &t).unwrap_err().to_bstring(), "*** Unknown command: zz");
        assert_eq!(rd("list [me x]", &t).unwrap_err().to_bstring(), "*** Usage: M[E]");
        assert_eq!(rd("list [new", &t).unwrap_err().to_bstring(), "*** LIST: a [ without its ]");
        assert_eq!(rd("list \"x", &t).unwrap_err().to_bstring(), "*** LIST: a \" without its \"");
        assert_eq!(rd("list ]", &t).unwrap_err().to_bstring(), "*** LIST: a ] without its [");
    }
}
