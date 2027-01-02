// SPDX-License-Identifier: ISC

//! The BBS's commands.  Each operation is bound by a definition in
//! `definitions/bbs.kdl` and carried out for the user of a [`Bbs`].  A
//! message list is a `Selection`, which messagesd resolves when a
//! command needs the messages.  The selection commands return one, and
//! commands such as READ, KILL and LIST take one as an argument.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use super::filing;
use super::format;
use super::format::Command;
use super::session::{Bbs, Placed};
use super::traffic::steps_taken;
use crate::command::eval::Commands;
use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::definitions::DateSpec;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::Part;
use crate::definitions::Value;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::session::Proven;
use crate::session::State;
use crate::session::mode::Next;
use crate::session::mode::didadit::Transfer;
use async_trait::async_trait;
use bstr::{BStr, BString, ByteSlice};
use messagesd_client::message::{AreaCounts, Category, Requester, Scope, SequenceMark};
use urf::station;
use urf_mail::message;
use urf_mail::message::{Selection, TypedArea, sequence};
use urf_mail::{Caller, ha, octets};
use userd_client::WriteError;
use userd_client::profile;

/// The BBS's operations, one variant for each that its definitions bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BbsCommands {
    Bye,
    /// O: call the talk service and ask for a person.
    Operator,
    Send {
        kind: message::Type,
        dst: message::Destination,
    },
    Read {
        which: Vec<Selection>,
    },
    Kill {
        which: Vec<Selection>,
    },
    Unkill {
        which: Vec<Selection>,
    },
    Mark {
        name: sequence::Name,
        which: Vec<Selection>,
        mark: SequenceMark,
    },
    Sequences,
    List(Listing),
    Area(Option<TypedArea>),
    /// NODE: go back to the node.
    Node,
    Chat,
    Version,
    Users,
    Categories,
    Info(Lookup),
    Reply {
        which: Selection,
    },
    Copy {
        which: Selection,
        to: station::Id,
    },
    /// A selection command, which returns the selection it names.
    Select(Selection),
    Within(TypedArea),
    Since(DateSpec),
    Date {
        days: i64,
    },
    Name(Option<BString>),
    HomeBbs {
        homebbs: Option<message::At>,
        hier: Option<Option<ha::Bbs>>,
    },
    Qth(Option<BString>),
    Zip(Option<BString>),
    SetPassword(BString),
    Profile,
    Download {
        file: BString,
    },
    Upload,
    MakeArea(TypedArea),
    RemoveArea(TypedArea),
    File {
        which: Selection,
        into: TypedArea,
    },
    Move {
        which: Selection,
        into: TypedArea,
    },
    Unfile {
        which: Vec<Selection>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listing {
    place: Option<Selection>,
    by: Vec<Selection>,
    last: Option<usize>,
    reversed: bool,
}

impl Listing {
    fn within(self, current: message::Area) -> Selection {
        let place = self.place.unwrap_or(Selection::Area(current));
        let mut which = self.by.into_iter().fold(place, both);
        if let Some(n) = self.last {
            which = Selection::Last(n, Box::new(which));
        }
        if self.reversed {
            which = Selection::Reversed(Box::new(which));
        }
        which
    }
}

fn both(a: Selection, b: Selection) -> Selection {
    Selection::And(Box::new(a), Box::new(b))
}

const WHICH: &[Reads] = &[Reads::required("which", ValueType::MsgList)];
const NAMED_AREA: &[Reads] = &[Reads::required("name", ValueType::Area)];
const WHICH_AND_AREA: &[Reads] =
    &[Reads::required("which", ValueType::MsgList), Reads::required("area", ValueType::Area)];
const CALL: &[Reads] = &[Reads::required("call", ValueType::Station)];
const A_AND_B: &[Reads] =
    &[Reads::required("a", ValueType::MsgList), Reads::required("b", ValueType::MsgList)];

const SIGNATURES: &[Signature] = &[
    Signature { operation: "bye", params: &[], quals: &[] },
    Signature { operation: "operator", params: &[], quals: &[] },
    Signature {
        operation: "send",
        params: &[
            Reads::required("to", ValueType::Word),
            Reads::optional("route", ValueType::Text),
        ],
        quals: &[
            Reads::optional("personal", ValueType::Bool),
            Reads::optional("bulletin", ValueType::Bool),
            Reads::optional("traffic", ValueType::Bool),
        ],
    },
    Signature { operation: "categories", params: &[], quals: &[] },
    Signature {
        operation: "area",
        params: &[Reads::optional("name", ValueType::Area)],
        quals: &[],
    },
    Signature {
        operation: "info",
        params: &[Reads::optional("call", ValueType::Station)],
        quals: &[
            Reads::optional("at", ValueType::Word),
            Reads::optional("zip", ValueType::Word),
            Reads::optional("home", ValueType::Word),
        ],
    },
    Signature { operation: "reply", params: WHICH, quals: &[] },
    Signature {
        operation: "copy",
        params: &[
            Reads::required("which", ValueType::MsgList),
            Reads::required("call", ValueType::Station),
        ],
        quals: &[],
    },
    Signature { operation: "read", params: WHICH, quals: &[] },
    Signature { operation: "kill", params: WHICH, quals: &[] },
    Signature { operation: "unkill", params: WHICH, quals: &[] },
    Signature {
        operation: "mark",
        params: &[
            Reads::optional("name", ValueType::Word),
            Reads::optional("which", ValueType::MsgList),
        ],
        quals: &[Reads::optional("delete", ValueType::Bool)],
    },
    Signature {
        operation: "list",
        params: &[Reads::optional("which", ValueType::MsgList)],
        quals: &[
            Reads::optional("reverse", ValueType::Bool),
            Reads::optional("last", ValueType::Int),
            Reads::optional("to", ValueType::Station),
            Reads::optional("from", ValueType::Station),
            Reads::optional("at", ValueType::Word),
            Reads::optional("personal", ValueType::Bool),
            Reads::optional("bulletin", ValueType::Word),
            Reads::optional("traffic", ValueType::Bool),
        ],
    },
    Signature { operation: "node", params: &[], quals: &[] },
    Signature { operation: "chat", params: &[], quals: &[] },
    Signature { operation: "version", params: &[], quals: &[] },
    Signature { operation: "users", params: &[], quals: &[] },
    Signature { operation: "personal", params: &[], quals: &[] },
    Signature { operation: "traffic", params: &[], quals: &[] },
    Signature {
        operation: "status",
        params: &[Reads::required("code", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "select-all", params: &[], quals: &[] },
    Signature { operation: "select-new", params: &[], quals: &[] },
    Signature {
        operation: "sequence",
        params: &[Reads::required("name", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "within", params: NAMED_AREA, quals: &[] },
    Signature { operation: "select-mine", params: &[], quals: &[] },
    Signature {
        operation: "last",
        params: &[Reads::required("n", ValueType::Int), Reads::optional("of", ValueType::MsgList)],
        quals: &[],
    },
    Signature {
        operation: "older",
        params: &[Reads::required("days", ValueType::Int)],
        quals: &[],
    },
    Signature {
        operation: "since",
        params: &[Reads::required("date", ValueType::Date)],
        quals: &[],
    },
    Signature { operation: "date", params: &[Reads::optional("days", ValueType::Int)], quals: &[] },
    Signature { operation: "from", params: CALL, quals: &[] },
    Signature { operation: "to", params: CALL, quals: &[] },
    Signature { operation: "at", params: &[Reads::required("bbs", ValueType::Word)], quals: &[] },
    Signature {
        operation: "bulletins",
        params: &[Reads::optional("category", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "and", params: A_AND_B, quals: &[] },
    Signature { operation: "or", params: A_AND_B, quals: &[] },
    Signature { operation: "not", params: &[Reads::required("a", ValueType::MsgList)], quals: &[] },
    Signature {
        operation: "name",
        params: &[Reads::optional("name", ValueType::Text)],
        quals: &[],
    },
    Signature {
        operation: "homebbs",
        params: &[Reads::optional("bbs", ValueType::Word)],
        quals: &[Reads::optional("hier", ValueType::Word)],
    },
    Signature {
        operation: "qth",
        params: &[Reads::optional("location", ValueType::Text)],
        quals: &[],
    },
    Signature { operation: "zip", params: &[Reads::optional("code", ValueType::Word)], quals: &[] },
    Signature {
        operation: "password",
        params: &[Reads::required("password", ValueType::Text)],
        quals: &[],
    },
    Signature { operation: "profile", params: &[], quals: &[] },
    Signature {
        operation: "download",
        params: &[Reads::required("file", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "upload", params: &[], quals: &[] },
    Signature { operation: "make-area", params: NAMED_AREA, quals: &[] },
    Signature { operation: "remove-area", params: NAMED_AREA, quals: &[] },
    Signature { operation: "file", params: WHICH_AND_AREA, quals: &[] },
    Signature { operation: "move", params: WHICH_AND_AREA, quals: &[] },
    Signature { operation: "unfile", params: WHICH, quals: &[] },
];

fn current(what: &str, value: impl AsRef<[u8]>) -> BString {
    if value.as_ref().is_empty() {
        format!("{what} is not set\n").into()
    } else {
        octets::between(&format!("{what} is "), value, "\n")
    }
}

async fn current_home(bbs: &Bbs) -> Result<BString, Diagnostic> {
    let profile = bbs.profile().await.map_err(|e| store_error(&e))?;
    let homebbs = current("HomeBBS", profile.homebbs.as_deref().unwrap_or_default());
    let hier = current("Hierarchical address", profile.hier.as_deref().unwrap_or_default());
    Ok(bstr::concat([homebbs, hier]).into())
}

pub(super) fn store_error(e: &impl std::fmt::Display) -> Diagnostic {
    log::error!("BBS store error: {e}");
    Diagnostic::Malformed { verb: "BBS".to_owned(), what: "system error, please try again".into() }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lookup {
    Operator(station::Callsign),
    At(message::At),
    Zip(BString),
    Home(BString),
    Nobody,
}

fn lookup(bound: &Invocation<'_>) -> Result<Lookup, Diagnostic> {
    if let Some(Value::Word(bbs)) = bound.qual("at")? {
        return Ok(Lookup::At(at_word(bound, bbs.as_ref())?));
    }
    if let Some(Value::Word(zip)) = bound.qual("zip")? {
        return Ok(Lookup::Zip(zip.to_ascii_uppercase().into()));
    }
    if let Some(Value::Word(area)) = bound.qual("home")? {
        return Ok(Lookup::Home(area.to_ascii_uppercase().into()));
    }
    match bound.param("call")? {
        Some(Value::Station(id)) => Ok(Lookup::Operator(*id.operator())),
        _ => Ok(Lookup::Nobody),
    }
}

/// Parse the BBS named in a selection as an AT address.
fn at_word(bound: &Invocation<'_>, word: &BStr) -> Result<message::At, Diagnostic> {
    message::At::new(word).ok_or_else(|| Diagnostic::Malformed {
        verb: bound.verb.name.clone(),
        what: octets::between("\"", word, "\" is not a BBS"),
    })
}

fn home_bbs(bound: &Invocation<'_>) -> Result<BbsCommands, Diagnostic> {
    let homebbs = bound.word_opt("bbs")?.map(|home| at_word(bound, home.as_ref())).transpose()?;
    let hier = match bound.qual("hier")? {
        Some(Value::Word(text)) => Some(hierarchical_address(bound, text)?),
        _ if bound.was_given("hier")? => return Err(Diagnostic::Usage(bound.verb.usage())),
        _ => homebbs.as_ref().and_then(|home| ha::Bbs::new(home.as_bstr())).map(Some),
    };
    Ok(BbsCommands::HomeBbs { homebbs, hier })
}

fn hierarchical_address(
    bound: &Invocation<'_>,
    text: &BString,
) -> Result<Option<ha::Bbs>, Diagnostic> {
    message::blank_or::parse(text).map_err(|_| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "/HIER".to_owned(),
        expected: "a hierarchical address such as KZ2X.#EMA.MA.USA.NOAM".to_owned(),
        got: text.clone(),
    })
}

fn category(bound: &Invocation<'_>, word: &BStr) -> Result<message::Recipient, Diagnostic> {
    message::Recipient::new(word).ok_or_else(|| Diagnostic::Malformed {
        verb: bound.verb.name.clone(),
        what: octets::between("\"", word, "\" is not a bulletin category"),
    })
}

fn kind_listed(bound: &Invocation<'_>) -> Result<Option<Selection>, Diagnostic> {
    if bound.was_given("personal")? {
        return Ok(Some(Selection::Kind(message::Type::Personal)));
    }
    if bound.was_given("traffic")? {
        return Ok(Some(Selection::Kind(message::Type::Traffic)));
    }
    if !bound.was_given("bulletin")? {
        return Ok(None);
    }
    let category = match bound.qual("bulletin")? {
        Some(Value::Word(word)) => Some(category(bound, word.as_ref())?),
        _ => None,
    };
    Ok(Some(Selection::Bulletins(category)))
}

fn listed(bound: &Invocation<'_>) -> Result<Listing, Diagnostic> {
    let place = match (bound.msg_list_opt("which")?, kind_listed(bound)?) {
        (Some(which), Some(kind)) => Some(both(which, kind)),
        (which, kind) => which.or(kind),
    };
    let mut by = Vec::new();
    if place.is_none() && bound.given.is_empty() {
        by.push(Selection::New);
    }
    if let Some(Value::Station(id)) = bound.qual("to")? {
        by.push(Selection::To(id.into()));
    }
    if let Some(Value::Station(id)) = bound.qual("from")? {
        by.push(Selection::From(id.into()));
    }
    if let Some(Value::Word(bbs)) = bound.qual("at")? {
        by.push(Selection::At(at_word(bound, bbs.as_ref())?));
    }
    let last = match bound.qual("last")? {
        Some(Value::Int(n)) => Some(usize::try_from(*n).unwrap_or(usize::MAX)),
        _ => None,
    };
    Ok(Listing { place, by, last, reversed: bound.flag("reverse")? })
}

fn sequence_name(bound: &Invocation<'_>, word: &BStr) -> Result<sequence::Name, Diagnostic> {
    sequence::Name::parse(word).map_err(|e| Diagnostic::Malformed {
        verb: bound.verb.name.clone(),
        what: e.to_string().into(),
    })
}

fn mark(bound: &Invocation<'_>) -> Result<BbsCommands, Diagnostic> {
    let usage = || Diagnostic::Usage(bound.verb.usage());
    let delete = bound.flag("delete")?;
    let Some(name) = bound.word_opt("name")? else {
        return if delete { Err(usage()) } else { Ok(BbsCommands::Sequences) };
    };
    let name = sequence_name(bound, name.as_ref())?;
    let which = bound.msg_lists("which")?;
    if which.is_empty() {
        return Err(usage());
    }
    let mark = if delete { SequenceMark::Delete } else { SequenceMark::Add };
    Ok(BbsCommands::Mark { name, which, mark })
}

pub(super) fn date(bound: &Invocation<'_>, name: &str) -> Result<DateSpec, Diagnostic> {
    let bad = |got: BString| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: name.to_owned(),
        expected: ValueType::Date.expected().to_owned(),
        got,
    };
    let Value::Date(date) = bound.required(name)? else {
        return Err(bad(bound.required(name)?.to_bstring()));
    };
    Ok(*date)
}

/// The message status given by a letter.  The definition restricts which
/// letters are accepted.
fn status(bound: &Invocation<'_>) -> Result<message::Status, Diagnostic> {
    let code = bound.word("code")?;
    code.chars().next().and_then(message::Status::from_char).ok_or_else(|| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "code".to_owned(),
        expected: "N, Y, F, H, K or D".to_owned(),
        got: code,
    })
}

/// The BBS named by `@ bbs` after SEND's station, if there is one.
fn route(bound: &Invocation<'_>) -> Result<Option<message::At>, Diagnostic> {
    let Some(route) = bound.text_opt("route")? else { return Ok(None) };
    let route = route.trim_ascii();
    let at = route.strip_prefix(b"@").ok_or_else(|| Diagnostic::Usage(bound.verb.usage()))?;
    message::At::new(at).map(Some).ok_or_else(|| Diagnostic::Malformed {
        verb: bound.verb.name.clone(),
        what: octets::between("\"", route, "\" does not name a BBS"),
    })
}

fn destination(bound: &Invocation<'_>) -> Result<message::Destination, Diagnostic> {
    let to = bound.word("to")?;
    let dst = message::Destination::parse(&to).map_err(|why| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "to".to_owned(),
        expected: match why {
            message::NotADestination::Email(_) => "an email address after SMTP:".to_owned(),
            message::NotADestination::Station(_) => "a station or a bulletin category".to_owned(),
        },
        got: to,
    })?;
    match (dst, route(bound)?) {
        (dst, None) => Ok(dst),
        (message::Destination::Station { to, at: None }, at) => {
            Ok(message::Destination::Station { to, at })
        }
        (_, Some(_)) => Err(Diagnostic::Usage(bound.verb.usage())),
    }
}

async fn send(
    bbs: &Bbs,
    caller: Caller,
    kind: message::Type,
    dst: message::Destination,
) -> Result<Evaluated, Diagnostic> {
    match bbs.compose(caller, kind, dst).await {
        Ok((composition, placed)) => Ok(Evaluated {
            value: placed.map(|placed| Value::Text(placed_note(&placed))),
            control: Control::Compose(Box::new(composition)),
        }),
        Err(why) => format::unread(&why, Command::Send).map(Evaluated::text),
    }
}

async fn upload(bbs: &Bbs, caller: Caller) -> Result<Evaluated, Diagnostic> {
    let own = message::Destination::Station { to: bbs.user().into(), at: None };
    match bbs.addressed(caller, message::Type::Personal, own).await {
        Ok(_) => Ok(Evaluated {
            value: Some(Value::Text("Send your file over DIDADIT.\n".into())),
            control: Control::Transition(Next::Didadit(Box::new(Transfer::Upload))),
        }),
        Err(why) => format::unread(&why, Command::Send).map(Evaluated::text),
    }
}

fn placed_note(placed: &Placed) -> BString {
    use userd_client::profile::Source;
    let from = match placed.from {
        Source::Profile => "HomeBBS",
        Source::WhitePages => "WP",
    };
    octets::between("Address @", &*placed.at, &format!(" added from {from}\n"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Chosen {
    Placed(message::Name),
    NoSuchSerial(message::Id),
}

impl Chosen {
    pub(super) fn to_bstring(&self) -> BString {
        match self {
            Self::Placed(name) => name.to_bstring(),
            Self::NoSuchSerial(id) => format!("#{id}").into(),
        }
    }
}

async fn chosen(
    bbs: &Bbs,
    which: &Selection,
    requester: Requester,
) -> Result<Vec<Chosen>, Diagnostic> {
    let areas = match which {
        Selection::Numbered(areas) => areas,
        Selection::Serial(id) => {
            let name = bbs.name_of(*id, requester).await.map_err(|e| store_error(&e))?;
            return Ok(vec![name.map_or(Chosen::NoSuchSerial(*id), Chosen::Placed)]);
        }
        which => {
            let found = bbs.select(which, requester).await.map_err(|e| store_error(&e))?;
            return Ok(found.into_iter().map(|entry| Chosen::Placed(entry.name)).collect());
        }
    };
    let mut chosen = Vec::new();
    for message::Numbered { area, spans } in areas {
        for &span in spans {
            if span.first() == span.last() {
                let name = message::Name { area: area.clone(), number: span.first() };
                chosen.push(Chosen::Placed(name));
                continue;
            }
            let numbered = message::Numbered { area: area.clone(), spans: vec![span] };
            let found = bbs.mail.messages.numbered(&numbered, requester).await;
            chosen.extend(found.map_err(|e| store_error(&e))?.into_iter().map(Chosen::Placed));
        }
    }
    Ok(chosen)
}

pub(super) async fn chosen_all(
    bbs: &Bbs,
    which: &[Selection],
    requester: Requester,
) -> Result<Vec<Chosen>, Diagnostic> {
    let mut all = Vec::new();
    for selection in which {
        all.extend(chosen(bbs, selection, requester).await?);
    }
    Ok(all)
}

pub(super) async fn each_chosen<F, P>(
    bbs: &Bbs,
    which: &[Selection],
    requester: Requester,
    one: impl Fn(message::Name) -> F,
) -> Result<Evaluated, Diagnostic>
where
    F: Future<Output = Result<P, Diagnostic>>,
    P: Into<Part>,
{
    let chosen = chosen_all(bbs, which, requester).await?;
    if chosen.is_empty() {
        return Ok(Evaluated::text("No messages.\n"));
    }
    let mut parts = Vec::new();
    for message in chosen {
        let answer = match message {
            Chosen::Placed(name) => one(name).await.map(Into::into),
            missing @ Chosen::NoSuchSerial(_) => Ok(format::not_found(missing.to_bstring()).into()),
        };
        match answer {
            Ok(part) => add(&mut parts, part),
            Err(why) => return Err(why.after((!parts.is_empty()).then(|| answered(parts)))),
        }
    }
    Ok(Evaluated::value(answered(parts)))
}

fn answered(parts: Vec<Part>) -> Value {
    if parts.iter().any(|part| part.message.is_some()) {
        Value::Parts(parts)
    } else {
        Value::Text(bstr::concat(parts.iter().map(|part| &part.text)).into())
    }
}

fn add(parts: &mut Vec<Part>, part: Part) {
    match parts.last_mut() {
        Some(last) if last.message.is_none() && part.message.is_none() => {
            last.text.extend_from_slice(&part.text);
        }
        _ => parts.push(part),
    }
}

async fn mark_each(
    bbs: &Bbs,
    name: &sequence::Name,
    which: &[Selection],
    mark: SequenceMark,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    let said = |changed: usize| match mark {
        SequenceMark::Add => format!("{changed} added to {name}.\n"),
        SequenceMark::Delete => format!("{changed} taken from {name}.\n"),
    };
    let mut changed = 0;
    for (before, selection) in which.iter().enumerate() {
        let scope = Scope { requester, killed: selection.killed() };
        let marked = async {
            let which = bbs.settled(selection, &scope).await?;
            bbs.mail.messages.mark_sequence(name, &which, mark, &scope).await
        };
        match marked.await {
            Ok(more) => changed += more,
            Err(e) => {
                let done = (before > 0).then(|| Value::Text(said(changed).into()));
                return Err(store_error(&e).after(done));
            }
        }
    }
    Ok(Evaluated::text(said(changed)))
}

async fn reply(
    bbs: &Bbs,
    which: &Selection,
    caller: Caller,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    let name = match chosen(bbs, which, requester).await?.into_iter().next() {
        Some(Chosen::Placed(name)) => name,
        Some(missing @ Chosen::NoSuchSerial(_)) => {
            return Ok(Evaluated::text(format::not_found(missing.to_bstring())));
        }
        None => return Ok(Evaluated::text("No messages.\n")),
    };
    match bbs.reply_to(&name, caller, requester).await {
        Ok((composition, placed)) => {
            let said = bstr::concat([
                placed.as_ref().map(placed_note).unwrap_or_default(),
                octets::between("Reply to ", composition.dst.to_bstring(), " -- Subject: "),
                octets::between("", composition.subject.as_deref().unwrap_or_default(), "\n"),
            ]);
            Ok(Evaluated {
                value: Some(Value::Text(said.into())),
                control: Control::Compose(Box::new(composition)),
            })
        }
        Err(why) => format::unread(&why, Command::Reply).map(Evaluated::text),
    }
}

async fn change_home(
    bbs: &Bbs,
    homebbs: Option<message::At>,
    hier: Option<Option<ha::Bbs>>,
) -> Result<Evaluated, Diagnostic> {
    const UPDATED: &str = "Profile updated.\n";
    let change = profile::Change { homebbs: homebbs.map(Some), hier, ..profile::Change::default() };
    change_profile(bbs, &change).await?;
    match current_home(bbs).await {
        Ok(home) => Ok(Evaluated::text(octets::between(UPDATED, home, ""))),
        Err(why) => Err(why.after(Some(Value::Text(UPDATED.into())))),
    }
}

async fn change_profile(bbs: &Bbs, change: &profile::Change) -> Result<(), Diagnostic> {
    match bbs.mail.profiles.change(bbs.user(), change).await {
        Ok(()) => Ok(()),
        Err(unanswered @ WriteError::Unanswered) => {
            log::warn!("BBS: {}'s profile: {unanswered}", bbs.user());
            Err(Diagnostic::Malformed {
                verb: "BBS".to_owned(),
                what: unanswered.to_string().into(),
            })
        }
        Err(WriteError::Failed(e)) => Err(store_error(&e)),
    }
}

async fn area(
    bbs: &Bbs,
    current: &mut message::Area,
    name: Option<&TypedArea>,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    let user = bbs.user();
    let area = name.map_or_else(|| current.clone(), |name| name.of(user));
    let counts = area_counts(bbs, &area, requester).await?;
    let own = [message::Area::of_user(user), message::Area::sent_by(user)];
    let may_be_empty = own.contains(&area) || is_made(bbs, &area, requester).await?;
    if name.is_some() && counts.count == 0 && !may_be_empty {
        return Ok(Evaluated::text(octets::between("No area ", area.path(), ".\n")));
    }
    *current = area;
    Ok(Evaluated::text(area_line(&counts)))
}

pub(super) async fn area_counts(
    bbs: &Bbs,
    area: &message::Area,
    requester: Requester,
) -> Result<AreaCounts, Diagnostic> {
    let count = async |which: Selection| {
        bbs.select(&which, requester).await.map(|found| found.len()).map_err(|e| store_error(&e))
    };
    let within = Selection::Area(area.clone());
    Ok(AreaCounts {
        area: area.clone(),
        count: count(within.clone()).await?,
        new: count(both(within, Selection::New)).await?,
    })
}

pub(super) fn area_line(AreaCounts { area, count, new }: &AreaCounts) -> BString {
    let messages = if *count == 1 { "message" } else { "messages" };
    octets::between("Area ", area.path(), &format!(": {count} {messages}, {new} new.\n"))
}

async fn is_made(
    bbs: &Bbs,
    area: &message::Area,
    requester: Requester,
) -> Result<bool, Diagnostic> {
    let Some(user) = area.user() else { return Ok(false) };
    let made = bbs.mail.messages.made_areas(&user, requester).await.map_err(|e| store_error(&e))?;
    Ok(made.iter().any(|made| made.area == *area))
}

async fn categories(bbs: &Bbs, requester: Requester) -> Result<Evaluated, Diagnostic> {
    let messages = &bbs.mail.messages;
    let bulletins = messages.categories(Some(bbs.user())).await.map_err(|e| store_error(&e))?;
    let made = messages.made_areas(bbs.user(), requester).await.map_err(|e| store_error(&e))?;
    if bulletins.is_empty() && made.is_empty() {
        return Ok(Evaluated::text("No bulletins.\n"));
    }
    let bulletins = bulletins.into_iter().filter_map(|Category { name, count, new, .. }| {
        Some(AreaCounts { area: message::Area::addressed_to(&name)?, count, new })
    });
    let lines = bulletins.chain(made).map(|AreaCounts { area, count, new }| {
        let area = octets::padded(area.path().as_ref(), 10);
        octets::between("", area, &format!(" {count:>5} {new:>5}\n"))
    });
    Ok(Evaluated::text(bstr::concat(lines)))
}

fn ask_operator(bbs: &Bbs) -> Evaluated {
    let Some(dst) = bbs.config.operator else {
        return Evaluated::text("*** Nobody to talk to here.  Leave mail instead.\n");
    };
    // The BBS calls the talk service as a client rather than keeping a
    // second copy of it.  Because the call names no port, packetd
    // serves the call here, over the loopback.  The talk service decides
    // whether anyone answers.
    let called = urf::transport::Called::Ax25 { port: None, dst, via: Vec::new() };
    Evaluated {
        value: Some(Value::Text(format!("Asking for a person at {called}...\n").into())),
        control: Control::Transition(Next::Call(called)),
    }
}

async fn look_up(bbs: &Bbs, lookup: Lookup) -> Result<Evaluated, Diagnostic> {
    use userd_client::profile::Query;
    let profiles = &bbs.mail.profiles;
    let (found, nobody) = match lookup {
        Lookup::Nobody => return Ok(Evaluated::text("Who?\n")),
        Lookup::Operator(operator) => (
            profiles.known(&operator).await.map(|known| known.into_iter().collect()),
            "Nobody here by that name",
        ),
        Lookup::At(bbs_call) => (
            profiles.known_by(&Query::HomeBbs(bbs_call)).await,
            "Nobody here whose home BBS is that",
        ),
        Lookup::Zip(zip) => {
            (profiles.known_by(&Query::Zip(zip)).await, "Nobody here in that postal code")
        }
        Lookup::Home(area) => {
            (profiles.known_by(&Query::Area(area)).await, "Nobody here in that area")
        }
    };
    let found: Vec<profile::Known> = found.map_err(|e| store_error(&e))?;
    if found.is_empty() {
        return Ok(Evaluated::text(format!("{nobody}.\n")));
    }
    Ok(Evaluated::text(format::format_known(&found)))
}

const MOST_YEARS_BETWEEN_LEAP_DAYS: i16 = 8;

fn latest(month: i8, day: i8, today: jiff::civil::Date) -> Option<jiff::civil::Date> {
    (0..=MOST_YEARS_BETWEEN_LEAP_DAYS)
        .filter_map(|years_ago| jiff::civil::Date::new(today.year() - years_ago, month, day).ok())
        .find(|date| *date <= today)
}

pub(super) fn calendar(
    bbs: &Bbs,
    verb: &str,
    place: &str,
    DateSpec { year, month, day }: DateSpec,
) -> Result<jiff::civil::Date, Diagnostic> {
    let date = match year {
        Some(year) => jiff::civil::Date::new(year, month, day).ok(),
        None => latest(month, day, bbs.today()),
    };
    date.ok_or_else(|| Diagnostic::BadValue {
        verb: verb.to_owned(),
        place: place.to_owned(),
        expected: ValueType::Date.expected().to_owned(),
        got: format!("{month:02}{day:02}").into(),
    })
}

fn today_plus(today: jiff::civil::Date, days: i64) -> Result<Evaluated, Diagnostic> {
    let date = today.checked_add(jiff::Span::new().days(days)).map_err(|e| {
        Diagnostic::Malformed { verb: "DATE".to_owned(), what: e.to_string().into() }
    })?;
    Ok(Evaluated::value(Value::Date(DateSpec {
        year: Some(date.year()),
        month: date.month(),
        day: date.day(),
    })))
}

fn filed(bbs: &Bbs, current: &message::Area, file: &BStr) -> Option<message::Name> {
    let (area, file) = match file.rsplit_once_str(b"/") {
        Some((area, file)) => (TypedArea::parse(area).ok()?.of(bbs.user()), file.as_bstr()),
        None => (current.clone(), file),
    };
    let number = urf_mail::file::number(file)?;
    Some(message::Name { area, number })
}

async fn download(
    bbs: &Bbs,
    current: &message::Area,
    file: &BStr,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    let Some(name) = filed(bbs, current, file) else {
        return Ok(Evaluated::text(format::not_found(file)));
    };
    let header = match bbs.header(&name, requester).await {
        Ok(header) => header,
        Err(why) => return format::unread(&why, Command::Download).map(Evaluated::text),
    };
    let file = urf_mail::file::name(name.number, &header);
    Ok(Evaluated {
        value: Some(Value::Text(format!("Sending {file} over DIDADIT.\n").into())),
        control: Control::Transition(Next::Didadit(Box::new(Transfer::Download {
            message: name,
            file,
        }))),
    })
}

impl BbsCommands {
    async fn perform(
        self,
        bbs: &Bbs,
        caller: Caller,
        requester: Requester,
        here: &mut message::Area,
        listed: &[userd_client::sessions::Session],
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::SetPassword(_) => Ok(Evaluated::text("Password updated.\n")),
            Self::Bye => Ok(Evaluated::then(Control::Exit)),
            Self::Operator => Ok(ask_operator(bbs)),
            Self::Send { kind, dst } => send(bbs, caller, kind, dst).await,
            Self::Read { which } => {
                each_chosen(bbs, &which, requester, |name| async move {
                    let read = match bbs.read(&name, requester).await {
                        Ok(read) => read,
                        Err(why) => return Ok(format::unread(&why, Command::Read)?.into()),
                    };
                    let mut text = format::format_message(&read);
                    text.extend_from_slice(&steps_taken(bbs, &name, requester).await?);
                    Ok(Part { text, message: Some(name) })
                })
                .await
            }
            Self::Kill { which } => {
                each_chosen(bbs, &which, requester, |name| async move {
                    match bbs.mail.messages.kill_message(name.clone(), requester).await {
                        Ok(()) => Ok(format::said_of(&name, "killed.")),
                        Err(why) => format::refused(&why, Command::Kill),
                    }
                })
                .await
            }
            Self::Unkill { which } => {
                each_chosen(bbs, &which, requester, |name| async move {
                    match bbs.mail.messages.unkill_message(name.clone(), requester).await {
                        Ok(()) => Ok(format::said_of(&name, "restored.")),
                        Err(why) => format::refused(&why, Command::Unkill),
                    }
                })
                .await
            }
            Self::Area(name) => area(bbs, here, name.as_ref(), requester).await,
            Self::List(listing) => {
                let which = listing.within(here.clone());
                let entries = bbs.select(&which, requester).await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::value(Value::MsgList(Selection::Listed(entries))))
            }
            Self::Mark { name, which, mark } => {
                mark_each(bbs, &name, &which, mark, requester).await
            }
            Self::Sequences => {
                let sequences =
                    bbs.mail.messages.sequences(bbs.user()).await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::text(format::format_sequences(&sequences)))
            }
            Self::Categories => categories(bbs, requester).await,
            Self::Reply { which } => reply(bbs, &which, caller, requester).await,
            Self::Copy { which, to } => {
                each_chosen(bbs, std::slice::from_ref(&which), requester, |name| async move {
                    match bbs.copy_to(&name, &to, caller, requester).await {
                        Ok((sent, placed)) => {
                            let note = placed.as_ref().map(placed_note).unwrap_or_default();
                            Ok(bstr::concat([note, format::format_send_result(&sent)]).into())
                        }
                        Err(why) => format::unread(&why, Command::Copy),
                    }
                })
                .await
            }
            Self::Info(lookup) => look_up(bbs, lookup).await,
            Self::Select(which) => Ok(Evaluated::value(Value::MsgList(which))),
            Self::Within(name) => {
                Ok(Evaluated::value(Value::MsgList(Selection::Area(name.of(bbs.user())))))
            }
            Self::Since(since) => {
                let date = calendar(bbs, "SINCE", "date", since)?;
                Ok(Evaluated::value(Value::MsgList(Selection::Since(date))))
            }
            Self::Date { days } => today_plus(bbs.today(), days),
            Self::Node => Ok(Evaluated::then(Control::Transition(Next::Node))),
            Self::Chat => Ok(Evaluated::then(Control::Transition(Next::Chat))),
            Self::Version => Ok(Evaluated::text(crate::commands::cmd_version())),
            Self::Users => Ok(Evaluated::text(crate::command::format::ResponseFormat::format(
                &crate::commands::users(listed, bbs.now()),
            ))),
            Self::Name(Some(name)) => {
                let change = profile::Change { name: Some(name), ..profile::Change::default() };
                change_profile(bbs, &change).await?;
                Ok(Evaluated::text("Name updated.\n"))
            }
            Self::Name(None) => {
                let profile = bbs.profile().await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::text(current("Name", &profile.name)))
            }
            Self::HomeBbs { homebbs: None, hier: None } => {
                Ok(Evaluated::text(current_home(bbs).await?))
            }
            Self::HomeBbs { homebbs, hier } => change_home(bbs, homebbs, hier).await,
            Self::Qth(Some(qth)) => {
                let change = profile::Change { qth: Some(qth), ..profile::Change::default() };
                change_profile(bbs, &change).await?;
                Ok(Evaluated::text("QTH updated.\n"))
            }
            Self::Qth(None) => {
                let profile = bbs.profile().await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::text(current("QTH", &profile.qth)))
            }
            Self::Zip(Some(zip)) => {
                let change = profile::Change { zip: Some(zip), ..profile::Change::default() };
                change_profile(bbs, &change).await?;
                Ok(Evaluated::text("ZIP updated.\n"))
            }
            Self::Zip(None) => {
                let profile = bbs.profile().await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::text(current("ZIP", &profile.zip)))
            }
            Self::Profile => Ok(Evaluated::text(format::format_profile(
                &bbs.profile().await.map_err(|e| store_error(&e))?,
            ))),
            Self::Download { file } => download(bbs, here, file.as_ref(), requester).await,
            Self::Upload => upload(bbs, caller).await,
            Self::MakeArea(name) => filing::make_area(bbs, &name.of(bbs.user()), requester).await,
            Self::RemoveArea(name) => {
                filing::remove_area(bbs, here, &name.of(bbs.user()), requester).await
            }
            Self::File { which, into } => {
                filing::file(bbs, &which, &into.of(bbs.user()), requester).await
            }
            Self::Move { which, into } => {
                filing::move_to(bbs, &which, &into.of(bbs.user()), requester).await
            }
            Self::Unfile { which } => filing::unfile(bbs, &which, requester).await,
        }
    }
}

impl Bound for BbsCommands {
    const NAME: &'static str = "BbsCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        let call = |bound: &Invocation<'_>| bound.station("call");
        Ok(match operation {
            "bye" => Self::Bye,
            "operator" => Self::Operator,
            "send" => Self::Send {
                kind: if bound.flag("bulletin")? {
                    message::Type::Bulletin
                } else if bound.flag("traffic")? {
                    message::Type::Traffic
                } else {
                    message::Type::Personal
                },
                dst: destination(bound)?,
            },
            "read" => Self::Read { which: bound.msg_lists("which")? },
            "kill" => Self::Kill { which: bound.msg_lists("which")? },
            "unkill" => Self::Unkill { which: bound.msg_lists("which")? },
            "mark" => mark(bound)?,
            "list" => Self::List(listed(bound)?),
            "area" => Self::Area(bound.area_opt("name")?),
            "categories" => Self::Categories,
            "info" => Self::Info(lookup(bound)?),
            "reply" => Self::Reply { which: bound.msg_list("which")? },
            "copy" => Self::Copy { which: bound.msg_list("which")?, to: call(bound)? },
            "node" => Self::Node,
            "chat" => Self::Chat,
            "version" => Self::Version,
            "users" => Self::Users,
            "personal" => Self::Select(Selection::Kind(message::Type::Personal)),
            "traffic" => Self::Select(Selection::Kind(message::Type::Traffic)),
            "status" => Self::Select(Selection::Status(status(bound)?)),
            "select-all" => Self::Select(Selection::All),
            "select-new" => Self::Select(Selection::New),
            "sequence" => Self::Select(Selection::Sequence(sequence_name(
                bound,
                bound.word("name")?.as_ref(),
            )?)),
            "within" => Self::Within(bound.area("name")?),
            "select-mine" => Self::Select(Selection::Mine),
            "last" => Self::Select(Selection::Last(
                usize::try_from(bound.int("n")?).unwrap_or(usize::MAX),
                Box::new(bound.msg_list_opt("of")?.unwrap_or(Selection::All)),
            )),
            "older" => Self::Select(Selection::OlderThan(bound.int_as("days")?)),
            "since" => Self::Since(date(bound, "date")?),
            "date" => Self::Date { days: bound.int_opt("days")?.unwrap_or(0) },
            "from" => Self::Select(Selection::From((&call(bound)?).into())),
            "to" => Self::Select(Selection::To((&call(bound)?).into())),
            "at" => Self::Select(Selection::At(at_word(bound, bound.word("bbs")?.as_ref())?)),
            "bulletins" => Self::Select(Selection::Bulletins(
                bound
                    .word_opt("category")?
                    .map(|word| category(bound, word.as_ref()))
                    .transpose()?,
            )),
            "and" => Self::Select(Selection::And(
                Box::new(bound.msg_list("a")?),
                Box::new(bound.msg_list("b")?),
            )),
            "or" => Self::Select(Selection::Or(
                Box::new(bound.msg_list("a")?),
                Box::new(bound.msg_list("b")?),
            )),
            "not" => Self::Select(Selection::Not(Box::new(bound.msg_list("a")?))),
            "name" => Self::Name(bound.text_opt("name")?),
            "homebbs" => home_bbs(bound)?,
            "qth" => Self::Qth(bound.text_opt("location")?),
            "zip" => Self::Zip(bound.word_opt("code")?),
            "password" => Self::SetPassword(bound.text("password")?),
            "profile" => Self::Profile,
            "download" => Self::Download { file: bound.word("file")? },
            "upload" => Self::Upload,
            "make-area" => Self::MakeArea(bound.area("name")?),
            "remove-area" => Self::RemoveArea(bound.area("name")?),
            "file" => Self::File { which: bound.msg_list("which")?, into: bound.area("area")? },
            "move" => Self::Move { which: bound.msg_list("which")?, into: bound.area("area")? },
            "unfile" => Self::Unfile { which: bound.msg_lists("which")? },
            other => return Err(Diagnostic::unknown(other)),
        })
    }
}

pub(crate) struct BbsContext {
    bbs: Bbs,
    area: message::Area,
}

impl BbsContext {
    pub(crate) fn new(bbs: Bbs) -> Self {
        let area = message::Area::of_user(bbs.user());
        Self { bbs, area }
    }
}

#[async_trait]
impl Commands for BbsCommands {
    type Context = BbsContext;

    fn area(context: &Self::Context) -> Option<message::Area> {
        Some(context.area.clone())
    }

    async fn run(
        self,
        context: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        if let Self::SetPassword(password) = &self {
            if state.proven == Proven::Nothing {
                return Err(Diagnostic::Malformed {
                    verb: "PASSWORD".to_owned(),
                    what: "first prove your callsign with PASSWORD at the node, or log in by SSH"
                        .into(),
                });
            }
            let Some(password) = octets::parse::<String>(password) else {
                return Err(Diagnostic::Malformed {
                    verb: "PASSWORD".to_owned(),
                    what: "a password is text in ASCII or UTF-8".into(),
                });
            };
            context.bbs.mail.auth.set_password(context.bbs.user(), &password).await.map_err(
                |e| Diagnostic::Malformed {
                    verb: "PASSWORD".to_owned(),
                    what: e.to_string().into(),
                },
            )?;
        }
        let listed = match &self {
            Self::Users => match state.sessions().list().await {
                Ok(listed) => listed,
                Err(e) => return Ok(Evaluated::text(format!("*** USERS: {e}\n"))),
            },
            _ => Vec::new(),
        };
        let requester = context.bbs.requester(state.proven);
        self.perform(&context.bbs, state.caller(), requester, &mut context.area, &listed).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::Definitions;
    use urf::station::testing::who;
    use urf_mail::message::testing::{area, recipient, selected, sender};

    const BBS: &str = include_str!("definitions/bbs.kdl");

    fn todo() -> sequence::Name {
        sequence::Name::parse("todo").unwrap()
    }

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(BBS).unwrap();
        assert_eq!(defs.binds(), Some("BbsCommands"));
        assert_eq!(defs.aligned_with(BbsCommands::signatures()), Ok(()));
        assert_eq!(defs.command("quit").unwrap().bind, "bye");
        assert_eq!(defs.command("q").unwrap().name, "QTH");
        assert_eq!(defs.command("lc").unwrap().bind, "categories");
        assert_eq!(defs.command("na").unwrap().bind, "name");
        assert_eq!(
            defs.command("l").unwrap().usage(),
            "L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=station] [/F[ROM]=station] \
             [/A[T]=word] [/P[ERSONAL]] [/B[ULLETIN]=word] [/T[RAFFIC]]"
        );
        assert_eq!(defs.command("r").unwrap().usage(), "R[EAD] which...");
        assert_eq!(defs.command("last").unwrap().usage(), "LAST n [of]");
        assert_eq!(defs.abbrev("lm").unwrap().expansion, "list [mine]");
        assert_eq!(defs.abbrev("LN").unwrap().expansion, "list [status N]");
        assert!(defs.command("la").is_none(), "LAST is spelled out");
        assert_eq!(defs.command("bul").unwrap().name, "BULLETINS");
        assert_eq!(defs.command("b").unwrap().name, "BYE");
    }

    #[test]
    fn a_misaligned_definition_is_named_precisely() {
        let listed =
            |kdl: &str| Definitions::parse(kdl).unwrap().aligned_with(BbsCommands::signatures());
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"id\" type=\"msglist\" } }"),
            Err("operation read reads parameter which, which READ does not declare".to_owned())
        );
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"which\" type=\"word\" } }"),
            Err("operation read reads parameter which as msglist, but READ declares it word"
                .to_owned())
        );
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"which\" type=\"msglist\" min=0 } }"),
            Err("operation read reads parameter which as msglist, but READ declares it optional msglist".to_owned())
        );
        assert_eq!(
            listed(
                "command \"r*ead\" help=\"Read\" { args { param \"which\" type=\"msglist\"; qual \"all\" type=\"bool\" } }"
            ),
            Err("READ declares qualifier ALL, which operation read does not read".to_owned())
        );
        assert_eq!(
            listed("command \"x*yz\" help=\"X\""),
            Err("XYZ binds operation xyz, which the set does not have".to_owned())
        );
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"which\" type=\"msglist\" } }"),
            Err("operation bye is bound by no command".to_owned())
        );
    }

    fn bound(line: &str) -> BbsCommands {
        let defs = Definitions::parse(BBS).unwrap();
        let mut bound = defs.resolve(line).unwrap();
        for value in bound.params.iter_mut().chain(bound.quals.values_mut()) {
            *value = value.clone().placed(&area("AX25"), &who("N7LEM"));
        }
        BbsCommands::bind(&bound.verb.bind, &bound).unwrap()
    }

    fn listed(line: &str) -> Selection {
        let BbsCommands::List(listing) = bound(line) else { panic!("{line} is not a listing") };
        listing.within(area("AX25"))
    }

    fn in_ax25(by: Selection) -> Selection {
        Selection::And(Box::new(Selection::Area(area("AX25"))), Box::new(by))
    }

    #[test]
    fn a_call_binds_to_its_typed_command() {
        assert_eq!(bound("r 42"), BbsCommands::Read { which: vec![selected("AX25/42")] });
        assert_eq!(bound("k 1-3,7"), BbsCommands::Kill { which: vec![selected("AX25/1-3,7")] });
        assert_eq!(
            bound("k 1 2-3"),
            BbsCommands::Kill { which: vec![selected("AX25/1"), selected("AX25/2-3")] }
        );
        assert_eq!(bound("unk 4"), BbsCommands::Unkill { which: vec![selected("AX25/4")] });
        assert_eq!(
            bound("mark Todo 4"),
            BbsCommands::Mark {
                name: todo(),
                which: vec![selected("AX25/4")],
                mark: SequenceMark::Add
            }
        );
        assert_eq!(
            bound("mark todo 4 7-8 /d"),
            BbsCommands::Mark {
                name: todo(),
                which: vec![selected("AX25/4"), selected("AX25/7-8")],
                mark: SequenceMark::Delete
            }
        );
        assert_eq!(bound("r wx/42"), BbsCommands::Read { which: vec![selected("WX/42")] });
        assert_eq!(bound("mark"), BbsCommands::Sequences);
        assert_eq!(bound("area"), BbsCommands::Area(None));
        assert_eq!(bound("ar wx"), BbsCommands::Area(Some(TypedArea::Named(area("WX")))));
        assert_eq!(bound("quit"), BbsCommands::Bye);
        assert_eq!(bound("o"), BbsCommands::Operator, "O asks for a person, as JNOS has it");
        assert_eq!(bound("node"), BbsCommands::Node);
        assert_eq!(bound("chat"), BbsCommands::Chat);
        assert_eq!(bound("v"), BbsCommands::Version);
        assert_eq!(bound("status n"), BbsCommands::Select(Selection::Status(message::Status::New)));
        assert_eq!(bound("traffic"), BbsCommands::Select(Selection::Kind(message::Type::Traffic)));
        assert_eq!(bound("mine"), BbsCommands::Select(Selection::Mine));
        assert_eq!(bound("new"), BbsCommands::Select(Selection::New));
        assert_eq!(bound("seq todo"), BbsCommands::Select(Selection::Sequence(todo())));
        assert_eq!(bound("within /wx"), BbsCommands::Within(TypedArea::Named(area("WX"))));
        assert_eq!(bound("within sent"), BbsCommands::Within(TypedArea::OwnSent));
        assert_eq!(bound("older 30"), BbsCommands::Select(Selection::OlderThan(30)));
        assert_eq!(
            bound("since 20260901"),
            BbsCommands::Since(DateSpec { year: Some(2026), month: 9, day: 1 })
        );
        assert_eq!(bound("from w1aw"), BbsCommands::Select(Selection::From(sender("W1AW"))));
        assert_eq!(
            bound("at noam"),
            BbsCommands::Select(Selection::At(message::At::new("NOAM").unwrap()))
        );
        assert_eq!(
            bound("SB wx @ noam"),
            BbsCommands::Send {
                kind: message::Type::Bulletin,
                dst: urf_mail::message::testing::station("WX", "NOAM"),
            }
        );
        assert_eq!(
            bound("s vk2dot"),
            BbsCommands::Send {
                kind: message::Type::Personal,
                dst: urf_mail::message::testing::station("VK2DOT", "")
            }
        );
        assert_eq!(bound("na John Smith"), BbsCommands::Name(Some("John Smith".into())));
        assert_eq!(
            bound("ho kz2x.ampr.org /hier=kz2x.#ema.ma.usa.noam"),
            BbsCommands::HomeBbs {
                homebbs: message::At::new("KZ2X.AMPR.ORG"),
                hier: Some(ha::Bbs::new("KZ2X.#EMA.MA.USA.NOAM"))
            }
        );
        assert_eq!(bound("ho"), BbsCommands::HomeBbs { homebbs: None, hier: None });
        assert_eq!(bound("ho /hier="), BbsCommands::HomeBbs { homebbs: None, hier: Some(None) });
        assert_eq!(bound("dd notes.txt"), BbsCommands::Download { file: "notes.txt".into() });
        let defs = Definitions::parse(BBS).unwrap();
        let bad = defs.resolve("s vk2dot noam").unwrap();
        assert_eq!(
            BbsCommands::bind("send", &bad).unwrap_err().to_bstring(),
            "*** Usage: S[END] to [route] [/P[ERSONAL]] [/B[ULLETIN]] [/T[RAFFIC]]"
        );
    }

    #[test]
    fn an_addressee_that_is_not_one_word_is_refused() {
        let defs = Definitions::parse(BBS).unwrap();
        let refused = |line: &str| {
            let bound = defs.resolve(line).unwrap();
            BbsCommands::bind(&bound.verb.bind, &bound).unwrap_err().to_bstring()
        };
        assert_eq!(
            refused("send \"all k\""),
            "*** SEND: to takes a station or a bulletin category, not \"all k\""
        );
        assert_eq!(
            refused("send smtp:nobody"),
            "*** SEND: to takes an email address after SMTP:, not \"smtp:nobody\""
        );
        assert_eq!(
            refused("list /bulletin=\"w x\""),
            "*** LIST: \"w x\" is not a bulletin category"
        );
    }

    #[test]
    fn a_listing_that_names_no_place_is_of_the_current_area() {
        assert_eq!(listed("l"), in_ax25(Selection::New));
        assert_eq!(listed("lr"), Selection::Reversed(Box::new(Selection::Area(area("AX25")))));
        assert_eq!(listed("ll 5"), Selection::Last(5, Box::new(Selection::Area(area("AX25")))));
        assert_eq!(listed("l< w1aw"), in_ax25(Selection::From(sender("W1AW"))));
        assert_eq!(listed("l> vk2dot"), in_ax25(Selection::To(recipient("VK2DOT"))));
        assert_eq!(listed("l@ noam"), in_ax25(Selection::At(message::At::new("NOAM").unwrap())));
        assert_eq!(
            listed("l /r /last=2 /from=w1aw"),
            Selection::Reversed(Box::new(Selection::Last(
                2,
                Box::new(in_ax25(Selection::From(sender("W1AW"))))
            )))
        );
    }

    #[test]
    fn a_listing_given_a_selection_or_a_kind_is_not_of_the_current_area() {
        let bulletins = |category: Option<&str>| Selection::Bulletins(category.map(recipient));
        assert_eq!(listed("l 5"), selected("AX25/5"));
        assert_eq!(listed("l wx/5"), selected("WX/5"));
        assert_eq!(listed("lb"), bulletins(None));
        assert_eq!(listed("lb wx"), bulletins(Some("WX")));
        assert_eq!(listed("l /traffic"), Selection::Kind(message::Type::Traffic));
        assert_eq!(listed("lp"), Selection::Kind(message::Type::Personal));
        assert_eq!(
            listed("list 1-3 /reverse"),
            Selection::Reversed(Box::new(selected("AX25/1-3")))
        );
        assert_eq!(listed("lb wx /rev"), Selection::Reversed(Box::new(bulletins(Some("WX")))));
        assert_eq!(
            listed("list /personal /to w1aw"),
            Selection::And(
                Box::new(Selection::Kind(message::Type::Personal)),
                Box::new(Selection::To(recipient("W1AW")))
            )
        );
        assert_eq!(
            listed("l/p/r/f KZ2X"),
            Selection::Reversed(Box::new(Selection::And(
                Box::new(Selection::Kind(message::Type::Personal)),
                Box::new(Selection::From(sender("KZ2X")))
            )))
        );
        assert_eq!(
            listed("l wx/1-9 /bulletin"),
            Selection::And(Box::new(selected("WX/1-9")), Box::new(bulletins(None)))
        );
    }

    #[test]
    fn a_call_binds_to_the_categories_a_lookup_a_reply_or_a_copy() {
        assert_eq!(bound("lc"), BbsCommands::Categories);
        assert_eq!(
            bound("i w1aw"),
            BbsCommands::Info(Lookup::Operator(station::Callsign::of("W1AW").unwrap()))
        );
        assert_eq!(
            bound("i@ w1aw"),
            BbsCommands::Info(Lookup::At(message::At::new("W1AW").unwrap()))
        );
        assert_eq!(bound("iz 06111"), BbsCommands::Info(Lookup::Zip("06111".into())));
        assert_eq!(bound("ih noam"), BbsCommands::Info(Lookup::Home("NOAM".into())));
        assert_eq!(bound("info"), BbsCommands::Info(Lookup::Nobody));
        assert_eq!(bound("sr 7"), BbsCommands::Reply { which: selected("AX25/7") });
        assert_eq!(
            bound("sc 7 VK2DOT"),
            BbsCommands::Copy {
                which: selected("AX25/7"),
                to: "VK2DOT".parse::<station::Id>().unwrap()
            }
        );
    }
}
