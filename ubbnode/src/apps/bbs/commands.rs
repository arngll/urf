// SPDX-License-Identifier: ISC

//! The BBS's commands as a typed set: what each definition in
//! `definitions/bbs.kdl` is bound to, and what running it does to
//! the controller.  A message list is a `Selection` the controller
//! answers when a command needs the messages; the selection
//! commands are worth one, and READ, KILL and LIST take one.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use super::controller::{Bbs, DeliverResult, HomeFrom, Placed, Read, Taken, UnkillResult};
use super::format;
use crate::apps::command::definitions::DateSpec;
use crate::apps::command::definitions::Diagnostic;
use crate::apps::command::definitions::Invocation;
use crate::apps::command::definitions::Value;
use crate::apps::command::definitions::ValueType;
use crate::apps::command::eval::Bound;
use crate::apps::command::eval::Commands;
use crate::apps::command::eval::Control;
use crate::apps::command::eval::Evaluated;
use crate::apps::command::eval::Reads;
use crate::apps::command::eval::Signature;
use crate::apps::session::State;
use crate::apps::session::mode::Next;
use crate::apps::session::mode::didadit::Transfer;
use async_trait::async_trait;
use urf::types::message;
use urf::types::message::Selection;
use urf::types::station;

/// What the BBS does, one variant per operation its definitions bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BbsCommands {
    Bye,
    /// O: ask for a person, which is a call to the talk service.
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
    Delivered {
        which: Vec<Selection>,
    },
    List {
        which: Selection,
    },
    /// NODE: back to the node.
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
    /// A selection command: worth the selection it names.
    Select(Selection),
    Since(DateSpec),
    Date {
        days: i64,
    },
    Name(Option<String>),
    HomeBbs(Option<message::At>),
    Qth(Option<String>),
    Zip(Option<String>),
    SetPassword(String),
    Profile,
    Download {
        file: String,
    },
    Upload,
}

const WHICH: &[Reads] = &[Reads::required("which", ValueType::MsgList)];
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
    Signature { operation: "delivered", params: WHICH, quals: &[] },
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
        quals: &[],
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
];

fn current(what: &str, value: &str) -> Result<Evaluated, Diagnostic> {
    if value.is_empty() {
        Ok(Evaluated::text(format!("{what} is not set\n")))
    } else {
        Ok(Evaluated::text(format!("{what} is {value}\n")))
    }
}

pub(super) fn store_error(e: &urf::store::StoreError) -> Diagnostic {
    log::error!("BBS store error: {e}");
    Diagnostic::Malformed {
        verb: "BBS".to_owned(),
        what: "system error, please try again".to_owned(),
    }
}

/// The message list declared as `name`.
fn selection(bound: &Invocation<'_>, name: &str) -> Result<Selection, Diagnostic> {
    match bound.required(name)? {
        Value::MsgList(which) => Ok(which.clone()),
        other => Err(Diagnostic::BadValue {
            verb: bound.verb.name.clone(),
            place: name.to_owned(),
            expected: ValueType::MsgList.expected().to_owned(),
            got: other.to_string(),
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lookup {
    Operator(station::Callsign),
    At(message::At),
    Zip(String),
    Home(String),
    Nobody,
}

fn lookup(bound: &Invocation<'_>) -> Result<Lookup, Diagnostic> {
    if let Some(Value::Word(bbs)) = bound.qual("at")? {
        return Ok(Lookup::At(at_word(bound, bbs)?));
    }
    if let Some(Value::Word(zip)) = bound.qual("zip")? {
        return Ok(Lookup::Zip(zip.to_ascii_uppercase()));
    }
    if let Some(Value::Word(area)) = bound.qual("home")? {
        return Ok(Lookup::Home(area.to_ascii_uppercase()));
    }
    match bound.param("call")? {
        Some(Value::Station(id)) => Ok(Lookup::Operator(id.operator().clone())),
        _ => Ok(Lookup::Nobody),
    }
}

/// A BBS a selection names, as an AT address reads it.
fn at_word(bound: &Invocation<'_>, word: &str) -> Result<message::At, Diagnostic> {
    message::At::new(word).ok_or_else(|| Diagnostic::Malformed {
        verb: bound.verb.name.clone(),
        what: format!("{word:?} is not a BBS"),
    })
}

fn listed(bound: &Invocation<'_>) -> Result<Selection, Diagnostic> {
    let mut which = selection_opt(bound, "which")?;
    let mut narrow = |by: Selection| {
        which = Some(match which.take() {
            Some(so_far) => Selection::And(Box::new(so_far), Box::new(by)),
            None => by,
        });
    };
    if bound.was_given("personal")? {
        narrow(Selection::Kind(message::Type::Personal));
    }
    if bound.was_given("traffic")? {
        narrow(Selection::Kind(message::Type::Traffic));
    }
    if bound.was_given("bulletin")? {
        let category = match bound.qual("bulletin")? {
            Some(Value::Word(word)) => Some(word.as_str().into()),
            _ => None,
        };
        narrow(Selection::Bulletins(category));
    }
    if let Some(Value::Station(id)) = bound.qual("to")? {
        narrow(Selection::To(id.into()));
    }
    if let Some(Value::Station(id)) = bound.qual("from")? {
        narrow(Selection::From(id.into()));
    }
    if let Some(Value::Word(bbs)) = bound.qual("at")? {
        narrow(Selection::At(at_word(bound, bbs)?));
    }
    let bare = which.is_none() && bound.given.is_empty();
    let mut which = which.unwrap_or(if bare { Selection::New } else { Selection::All });
    if let Some(Value::Int(n)) = bound.qual("last")? {
        which = Selection::Last(usize::try_from(*n).unwrap_or(usize::MAX), Box::new(which));
    }
    if bound.flag("reverse")? {
        which = Selection::Reversed(Box::new(which));
    }
    Ok(which)
}

fn selections(bound: &Invocation<'_>, name: &str) -> Result<Vec<Selection>, Diagnostic> {
    bound
        .params_from(name)?
        .iter()
        .map(|value| match value {
            Value::MsgList(which) => Ok(which.clone()),
            other => Err(Diagnostic::BadValue {
                verb: bound.verb.name.clone(),
                place: name.to_owned(),
                expected: ValueType::MsgList.expected().to_owned(),
                got: other.to_string(),
            }),
        })
        .collect()
}

fn selection_opt(bound: &Invocation<'_>, name: &str) -> Result<Option<Selection>, Diagnostic> {
    match bound.param(name)? {
        None => Ok(None),
        Some(Value::MsgList(which)) => Ok(Some(which.clone())),
        Some(other) => Err(Diagnostic::BadValue {
            verb: bound.verb.name.clone(),
            place: name.to_owned(),
            expected: ValueType::MsgList.expected().to_owned(),
            got: other.to_string(),
        }),
    }
}

fn date(bound: &Invocation<'_>, name: &str) -> Result<DateSpec, Diagnostic> {
    let bad = |got: String| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: name.to_owned(),
        expected: ValueType::Date.expected().to_owned(),
        got,
    };
    let Value::Date(date) = bound.required(name)? else {
        return Err(bad(bound.required(name)?.to_string()));
    };
    Ok(*date)
}

/// The status a letter names; the definition restricts the letters.
fn status(bound: &Invocation<'_>) -> Result<message::Status, Diagnostic> {
    let code = bound.word("code")?;
    code.chars().next().and_then(message::Status::from_char).ok_or_else(|| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "code".to_owned(),
        expected: "N, Y, F, H, K or D".to_owned(),
        got: code,
    })
}

fn days(bound: &Invocation<'_>) -> Result<u32, Diagnostic> {
    let n = bound.int("days")?;
    u32::try_from(n).map_err(|_| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "days".to_owned(),
        expected: "days".to_owned(),
        got: n.to_string(),
    })
}

/// The route after SEND's station: `@ bbs`, or nothing.
fn route(bound: &Invocation<'_>) -> Result<Option<message::At>, Diagnostic> {
    match bound.text_opt("route")? {
        None => Ok(None),
        Some(route) => match route.trim().strip_prefix('@') {
            Some(at) => Ok(message::At::new(at)),
            None => Err(Diagnostic::Usage(bound.verb.usage())),
        },
    }
}

fn destination(bound: &Invocation<'_>) -> Result<message::Destination, Diagnostic> {
    let to = bound.word("to")?;
    let dst = message::Destination::parse(&to).map_err(|_| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "to".to_owned(),
        expected: "an email address after SMTP:".to_owned(),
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

fn send(
    bbs: &mut Bbs,
    kind: message::Type,
    dst: message::Destination,
) -> Result<Evaluated, Diagnostic> {
    if !bbs.reaches(&dst) {
        return Ok(Evaluated::text("*** Internet mail is not configured on this BBS\n".to_owned()));
    }
    Ok(match bbs.compose(kind, dst).map_err(|e| store_error(&e))? {
        Some(placed) => Evaluated::text(placed_note(&placed)),
        None => Evaluated::nothing(),
    })
}

fn placed_note(placed: &Placed) -> String {
    let from = match placed.from {
        HomeFrom::User => "HomeBBS",
        HomeFrom::WhitePages => "WP",
    };
    format!("Address @{} added from {from}\n", placed.at)
}

/// The messages a selection means, as ids: numbers as given, so a
/// message that is not there or not the user's is answered for by
/// number; anything else as the store answers it.
pub(super) fn chosen(bbs: &Bbs, which: &Selection) -> Result<Vec<message::Id>, Diagnostic> {
    match which {
        Selection::Ids(ids) => Ok(ids.clone()),
        other => {
            Ok(bbs.select(other).map_err(|e| store_error(&e))?.into_iter().map(|h| h.id).collect())
        }
    }
}

fn each_chosen(
    bbs: &mut Bbs,
    which: &[Selection],
    mut one: impl FnMut(&mut Bbs, message::Id) -> Result<String, Diagnostic>,
) -> Result<Evaluated, Diagnostic> {
    let mut ids = Vec::new();
    for selection in which {
        ids.extend(chosen(bbs, selection)?);
    }
    if ids.is_empty() {
        return Ok(Evaluated::text("No messages.\n".to_owned()));
    }
    let mut out = String::new();
    for id in ids {
        out.push_str(&one(bbs, id)?);
    }
    Ok(Evaluated::text(out))
}

fn ask_operator(bbs: &Bbs, state: &State) -> Result<Evaluated, Diagnostic> {
    let Some(dst) = bbs.talks_at().cloned() else {
        return Ok(Evaluated::text(
            "*** Nobody to talk to here.  Leave mail instead.\n".to_owned(),
        ));
    };
    // The BBS reaches the talk service as a client, over
    // the loopback, rather than keeping a second copy of
    // it: naming no port is what says the engine serves
    // the call here.  Whether anyone answers is the talk
    // service's to say, not the BBS's to guess.
    let endpoint = urf::transport::Endpoint::Ax25 {
        port: None,
        dst,
        via: Vec::new(),
        src: state.node_id().clone(),
    };
    Ok(Evaluated {
        value: Some(Value::Text(format!("Asking for a person at {endpoint}...\n"))),
        control: Control::Transition(Next::Call(endpoint)),
    })
}

fn look_up(bbs: &Bbs, lookup: Lookup) -> Result<Evaluated, Diagnostic> {
    use crate::store::Query;
    let by = |query: Query| bbs.known_by(&query).map_err(|e| store_error(&e));
    let (found, nobody) = match lookup {
        Lookup::Nobody => return Ok(Evaluated::text("Who?\n".to_owned())),
        Lookup::Operator(operator) => (
            bbs.known(&operator)
                .map_err(|e| store_error(&e))?
                .map_or_else(Vec::new, |one| vec![one]),
            "Nobody here by that name",
        ),
        Lookup::At(bbs_call) => {
            (by(Query::HomeBbs(bbs_call))?, "Nobody here whose home BBS is that")
        }
        Lookup::Zip(zip) => (by(Query::Zip(zip))?, "Nobody here in that postal code"),
        Lookup::Home(area) => (by(Query::Area(area))?, "Nobody here in that area"),
    };
    if found.is_empty() {
        return Ok(Evaluated::text(format!("{nobody}.\n")));
    }
    Ok(Evaluated::text(format::format_known(&found)))
}

fn today_plus(today: jiff::civil::Date, days: i64) -> Result<Evaluated, Diagnostic> {
    let date = today
        .checked_add(jiff::Span::new().days(days))
        .map_err(|e| Diagnostic::Malformed { verb: "DATE".to_owned(), what: e.to_string() })?;
    Ok(Evaluated::value(Value::Date(DateSpec {
        year: Some(date.year()),
        month: date.month(),
        day: date.day(),
    })))
}

fn download(bbs: &mut Bbs, file: &str) -> Result<Evaluated, Diagnostic> {
    let Some(id) = crate::apps::ftp::parse_msg_id(file) else {
        return Ok(Evaluated::text("No such message.\n".to_owned()));
    };
    match bbs.read(id).map_err(|e| store_error(&e))? {
        Read::Message(content) => {
            let name = crate::apps::ftp::msg_filename(&content.header);
            Ok(Evaluated {
                value: Some(Value::Text(format!("Sending {name} over DIDADIT.\n"))),
                control: Control::Transition(Next::Didadit(Transfer::Download { id, name })),
            })
        }
        Read::NotFound => Ok(Evaluated::text("No such message.\n".to_owned())),
        Read::NotYours => Ok(Evaluated::text("That message is not yours.\n".to_owned())),
    }
}

impl BbsCommands {
    fn perform(self, bbs: &mut Bbs, state: &State) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::SetPassword(_) => Ok(Evaluated::text("Password updated.\n".to_owned())),
            Self::Bye => Ok(Evaluated::then(Control::Exit)),
            Self::Operator => ask_operator(bbs, state),
            Self::Send { kind, dst } => send(bbs, kind, dst),
            Self::Read { which } => each_chosen(bbs, &which, |bbs, id| {
                Ok(format::format_message(&bbs.read(id).map_err(|e| store_error(&e))?))
            }),
            Self::Kill { which } => each_chosen(bbs, &which, |bbs, id| {
                Ok(format::format_kill_result(&bbs.kill(id).map_err(|e| store_error(&e))?))
            }),
            Self::Unkill { which } => each_chosen(bbs, &which, |bbs, id| {
                Ok(match bbs.unkill(id).map_err(|e| store_error(&e))? {
                    UnkillResult::Unkilled(id) => format!("Message {id} restored.\n"),
                    UnkillResult::NotYours => {
                        "Not authorized to restore this message.\n".to_owned()
                    }
                })
            }),
            Self::Delivered { which } => each_chosen(bbs, &which, |bbs, id| {
                Ok(match bbs.deliver(id).map_err(|e| store_error(&e))? {
                    DeliverResult::Delivered(id) => format!("Message {id} delivered.\n"),
                    DeliverResult::NotYours => {
                        "Not authorized to deliver this message.\n".to_owned()
                    }
                    DeliverResult::NotTraffic => format!("Message {id} is not traffic.\n"),
                })
            }),
            Self::List { which } => {
                let headers = bbs.list(&which).map_err(|e| store_error(&e))?;
                Ok(Evaluated::value(Value::MsgList(Selection::Listed(headers))))
            }
            Self::Categories => {
                let categories = bbs.categories().map_err(|e| store_error(&e))?;
                if categories.is_empty() {
                    return Ok(Evaluated::text("No bulletins.\n".to_owned()));
                }
                let mut out = String::new();
                for (category, count) in categories {
                    let _ = writeln!(out, "{category:<10} {count:>5}");
                }
                Ok(Evaluated::text(out))
            }
            Self::Reply { which } => {
                let Some(id) = chosen(bbs, &which)?.into_iter().next() else {
                    return Ok(Evaluated::text("No messages.\n".to_owned()));
                };
                match bbs.reply_to(id).map_err(|e| store_error(&e))? {
                    Taken::Got((composing, placed)) => Ok(Evaluated::text(format!(
                        "{}Reply to {} -- Subject: {}\n",
                        placed.as_ref().map(placed_note).unwrap_or_default(),
                        composing.dst,
                        composing.subject.unwrap_or_default()
                    ))),
                    Taken::NotFound => Ok(Evaluated::text("No such message.\n".to_owned())),
                    Taken::NotYours => {
                        Ok(Evaluated::text("That message is not yours.\n".to_owned()))
                    }
                }
            }
            Self::Copy { which, to } => {
                each_chosen(bbs, std::slice::from_ref(&which), |bbs, id| {
                    Ok(match bbs.copy_to(id, &to) {
                        Ok(Taken::Got(sent)) => format::format_send_result(&sent),
                        Ok(Taken::NotFound) => "No such message.\n".to_owned(),
                        Ok(Taken::NotYours) => "That message is not yours.\n".to_owned(),
                        Err(e) => {
                            log::error!("BBS copy: {e}");
                            "System error, please try again.\n".to_owned()
                        }
                    })
                })
            }
            Self::Info(lookup) => look_up(bbs, lookup),
            Self::Select(which) => Ok(Evaluated::value(Value::MsgList(which))),
            Self::Since(DateSpec { year, month, day }) => {
                let date =
                    jiff::civil::Date::new(year.unwrap_or_else(|| bbs.today().year()), month, day)
                        .map_err(|_| Diagnostic::BadValue {
                            verb: "SINCE".to_owned(),
                            place: "date".to_owned(),
                            expected: ValueType::Date.expected().to_owned(),
                            got: format!("{month:02}{day:02}"),
                        })?;
                Ok(Evaluated::value(Value::MsgList(Selection::Since(date))))
            }
            Self::Date { days } => today_plus(bbs.today(), days),
            Self::Node => Ok(Evaluated::then(Control::Transition(Next::Node))),
            Self::Chat => Ok(Evaluated::then(Control::Transition(Next::Chat))),
            Self::Version => Ok(Evaluated::text(crate::apps::commands::cmd_version())),
            Self::Users => {
                let Some(sessions) = state.sessions() else {
                    return Ok(Evaluated::text("No sessions.\n".to_owned()));
                };
                Ok(Evaluated::text(crate::apps::format::ResponseFormat::format(
                    &crate::apps::commands::query_users(&sessions),
                )))
            }
            Self::Name(Some(name)) => {
                bbs.set_name(&name).map_err(|e| store_error(&e))?;
                Ok(Evaluated::text("Name updated.\n".to_owned()))
            }
            Self::Name(None) => {
                current("Name", &bbs.view_profile().map_err(|e| store_error(&e))?.name)
            }
            Self::HomeBbs(Some(home)) => {
                bbs.set_homebbs(&home).map_err(|e| store_error(&e))?;
                Ok(Evaluated::text("HomeBBS updated.\n".to_owned()))
            }
            Self::HomeBbs(None) => current(
                "HomeBBS",
                bbs.view_profile()
                    .map_err(|e| store_error(&e))?
                    .homebbs
                    .as_deref()
                    .unwrap_or_default(),
            ),
            Self::Qth(Some(qth)) => {
                bbs.set_qth(&qth).map_err(|e| store_error(&e))?;
                Ok(Evaluated::text("QTH updated.\n".to_owned()))
            }
            Self::Qth(None) => {
                current("QTH", &bbs.view_profile().map_err(|e| store_error(&e))?.qth)
            }
            Self::Zip(Some(zip)) => {
                bbs.set_zip(&zip).map_err(|e| store_error(&e))?;
                Ok(Evaluated::text("ZIP updated.\n".to_owned()))
            }
            Self::Zip(None) => {
                current("ZIP", &bbs.view_profile().map_err(|e| store_error(&e))?.zip)
            }
            Self::Profile => Ok(Evaluated::text(format::format_profile(
                &bbs.view_profile().map_err(|e| store_error(&e))?,
            ))),
            Self::Download { file } => download(bbs, &file),
            Self::Upload => Ok(Evaluated {
                value: Some(Value::Text("Send your file over DIDADIT.\n".to_owned())),
                control: Control::Transition(Next::Didadit(Transfer::Upload)),
            }),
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
            "read" => Self::Read { which: selections(bound, "which")? },
            "kill" => Self::Kill { which: selections(bound, "which")? },
            "unkill" => Self::Unkill { which: selections(bound, "which")? },
            "delivered" => Self::Delivered { which: selections(bound, "which")? },
            "list" => Self::List { which: listed(bound)? },
            "categories" => Self::Categories,
            "info" => Self::Info(lookup(bound)?),
            "reply" => Self::Reply { which: selection(bound, "which")? },
            "copy" => Self::Copy { which: selection(bound, "which")?, to: call(bound)? },
            "node" => Self::Node,
            "chat" => Self::Chat,
            "version" => Self::Version,
            "users" => Self::Users,
            "personal" => Self::Select(Selection::Kind(message::Type::Personal)),
            "traffic" => Self::Select(Selection::Kind(message::Type::Traffic)),
            "status" => Self::Select(Selection::Status(status(bound)?)),
            "select-all" => Self::Select(Selection::All),
            "select-new" => Self::Select(Selection::New),
            "select-mine" => Self::Select(Selection::Mine),
            "last" => Self::Select(Selection::Last(
                usize::try_from(bound.int("n")?).unwrap_or(usize::MAX),
                Box::new(selection_opt(bound, "of")?.unwrap_or(Selection::All)),
            )),
            "older" => Self::Select(Selection::OlderThan(days(bound)?)),
            "since" => Self::Since(date(bound, "date")?),
            "date" => Self::Date { days: bound.int_opt("days")?.unwrap_or(0) },
            "from" => Self::Select(Selection::From((&call(bound)?).into())),
            "to" => Self::Select(Selection::To((&call(bound)?).into())),
            "at" => Self::Select(Selection::At(at_word(bound, &bound.word("bbs")?)?)),
            "bulletins" => Self::Select(Selection::Bulletins(
                bound.word_opt("category")?.map(|category| category.as_str().into()),
            )),
            "and" => Self::Select(Selection::And(
                Box::new(selection(bound, "a")?),
                Box::new(selection(bound, "b")?),
            )),
            "or" => Self::Select(Selection::Or(
                Box::new(selection(bound, "a")?),
                Box::new(selection(bound, "b")?),
            )),
            "not" => Self::Select(Selection::Not(Box::new(selection(bound, "a")?))),
            "name" => Self::Name(bound.text_opt("name")?),
            "homebbs" => {
                Self::HomeBbs(bound.word_opt("bbs")?.map(|home| at_word(bound, &home)).transpose()?)
            }
            "qth" => Self::Qth(bound.text_opt("location")?),
            "zip" => Self::Zip(bound.word_opt("code")?),
            "password" => Self::SetPassword(bound.text("password")?),
            "profile" => Self::Profile,
            "download" => Self::Download { file: bound.word("file")? },
            "upload" => Self::Upload,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

pub(crate) struct BbsContext {
    bbs: Arc<Mutex<Bbs>>,
    identity: urf::identity::Local,
}

impl BbsContext {
    pub(crate) fn new(bbs: Arc<Mutex<Bbs>>, identity: urf::identity::Local) -> Self {
        Self { bbs, identity }
    }
}

#[async_trait]
impl Commands for BbsCommands {
    type Context = BbsContext;

    async fn run(
        self,
        context: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        if let Self::SetPassword(password) = &self {
            let (operator, params) = {
                let bbs = context.bbs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                (bbs.operator().clone(), bbs.password_hash().clone())
            };
            context.identity.set_password(&params, &operator, password).await.map_err(|e| {
                Diagnostic::Malformed { verb: "PASSWORD".to_owned(), what: e.to_string() }
            })?;
        }
        let mut bbs = context.bbs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.perform(&mut bbs, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::Definitions;

    const BBS: &str = include_str!("definitions/bbs.kdl");

    fn ids(v: &[u32]) -> Selection {
        Selection::Ids(v.iter().map(|n| message::Id(*n)).collect())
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
        assert_eq!(defs.abbrev("lm"), Some("list [mine]"));
        assert_eq!(defs.abbrev("LN"), Some("list [status N]"));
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
        let bound = defs.resolve(line).unwrap();
        BbsCommands::bind(&bound.verb.bind, &bound).unwrap()
    }

    #[test]
    fn a_call_binds_to_its_typed_command() {
        assert_eq!(bound("r 42"), BbsCommands::Read { which: vec![ids(&[42])] });
        assert_eq!(bound("k 1-3,7"), BbsCommands::Kill { which: vec![ids(&[1, 2, 3, 7])] });
        assert_eq!(bound("k 1 2-3"), BbsCommands::Kill { which: vec![ids(&[1]), ids(&[2, 3])] });
        assert_eq!(bound("unk 4"), BbsCommands::Unkill { which: vec![ids(&[4])] });
        assert_eq!(bound("deliv 5"), BbsCommands::Delivered { which: vec![ids(&[5])] });
        assert_eq!(bound("quit"), BbsCommands::Bye);
        assert_eq!(bound("o"), BbsCommands::Operator, "O asks for a person, as JNOS has it");
        assert_eq!(bound("node"), BbsCommands::Node);
        assert_eq!(bound("chat"), BbsCommands::Chat);
        assert_eq!(bound("v"), BbsCommands::Version);
        assert_eq!(bound("l 5"), BbsCommands::List { which: ids(&[5]) });
        assert_eq!(bound("lb"), BbsCommands::List { which: Selection::Bulletins(None) });
        assert_eq!(
            bound("lb wx"),
            BbsCommands::List { which: Selection::Bulletins(Some("WX".into())) }
        );
        assert_eq!(bound("l> vk2dot"), BbsCommands::List { which: Selection::To("VK2DOT".into()) });
        assert_eq!(bound("l< w1aw"), BbsCommands::List { which: Selection::From("W1AW".into()) });
        assert_eq!(
            bound("l@ noam"),
            BbsCommands::List { which: Selection::At(message::At::new("NOAM").unwrap()) }
        );
        assert_eq!(
            bound("lt"),
            BbsCommands::List { which: Selection::Kind(message::Type::Traffic) }
        );
        assert_eq!(
            bound("ll 5"),
            BbsCommands::List { which: Selection::Last(5, Box::new(Selection::All)) }
        );
        assert_eq!(bound("status n"), BbsCommands::Select(Selection::Status(message::Status::New)));
        assert_eq!(bound("traffic"), BbsCommands::Select(Selection::Kind(message::Type::Traffic)));
        assert_eq!(bound("mine"), BbsCommands::Select(Selection::Mine));
        assert_eq!(bound("older 30"), BbsCommands::Select(Selection::OlderThan(30)));
        assert_eq!(
            bound("since 20260901"),
            BbsCommands::Since(DateSpec { year: Some(2026), month: 9, day: 1 })
        );
        assert_eq!(bound("from w1aw"), BbsCommands::Select(Selection::From("W1AW".into())));
        assert_eq!(
            bound("at noam"),
            BbsCommands::Select(Selection::At(message::At::new("NOAM").unwrap()))
        );
        assert_eq!(
            bound("SB wx @ noam"),
            BbsCommands::Send {
                kind: message::Type::Bulletin,
                dst: urf::test_util::station("WX", "NOAM"),
            }
        );
        assert_eq!(
            bound("s vk2dot"),
            BbsCommands::Send {
                kind: message::Type::Personal,
                dst: urf::test_util::station("VK2DOT", "")
            }
        );
        assert_eq!(bound("na John Smith"), BbsCommands::Name(Some("John Smith".into())));
        assert_eq!(bound("dd notes.txt"), BbsCommands::Download { file: "notes.txt".into() });
        let defs = Definitions::parse(BBS).unwrap();
        let bad = defs.resolve("s vk2dot noam").unwrap();
        assert_eq!(
            BbsCommands::bind("send", &bad).unwrap_err().to_string(),
            "*** Usage: S[END] to [route] [/P[ERSONAL]] [/B[ULLETIN]] [/T[RAFFIC]]"
        );
    }

    #[test]
    fn a_listing_runs_newest_first_when_asked_and_names_the_categories_on_offer() {
        assert_eq!(
            bound("lr"),
            BbsCommands::List { which: Selection::Reversed(Box::new(Selection::All)) }
        );
        assert_eq!(
            bound("list 1-3 /reverse"),
            BbsCommands::List { which: Selection::Reversed(Box::new(ids(&[1, 2, 3]))) }
        );
        assert_eq!(
            bound("lb wx /rev"),
            BbsCommands::List {
                which: Selection::Reversed(Box::new(Selection::Bulletins(Some("WX".into()))))
            }
        );
        assert_eq!(
            bound("list /personal /to w1aw"),
            BbsCommands::List {
                which: Selection::And(
                    Box::new(Selection::Kind(message::Type::Personal)),
                    Box::new(Selection::To("W1AW".into()))
                )
            }
        );
        assert_eq!(bound("list"), BbsCommands::List { which: Selection::New });
        assert_eq!(
            bound("l/p/r/f KZ2X"),
            BbsCommands::List {
                which: Selection::Reversed(Box::new(Selection::And(
                    Box::new(Selection::Kind(message::Type::Personal)),
                    Box::new(Selection::From("KZ2X".into()))
                )))
            }
        );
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
        assert_eq!(bound("sr 7"), BbsCommands::Reply { which: ids(&[7]) });
        assert_eq!(
            bound("sc 7 VK2DOT"),
            BbsCommands::Copy { which: ids(&[7]), to: station::Id::parse("VK2DOT").unwrap() }
        );
    }
}
