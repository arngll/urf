// SPDX-License-Identifier: MIT

//! The BBS's commands as a typed set: what each definition in
//! `definitions/bbs.kdl` is bound to, and what running it does to
//! the controller.  A message list is a `Selection` the controller
//! answers when a command needs the messages; the selection
//! commands are worth one, and READ, KILL and LIST take one.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use super::controller::{Bbs, DeliverResult, Taken, UnkillResult};
use super::format;
use crate::apps::command::definitions::{DateSpec, Diagnostic, Invocation, Value, ValueType};
use crate::apps::command::eval::{Bound, Commands, Control, Evaluated, Reads, Signature};
use crate::apps::session::State;
use crate::apps::session::mode::Next;
use crate::types::message::{self, Selection};
use crate::types::station;
use async_trait::async_trait;

/// What the BBS does, one variant per operation its definitions bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BbsCommands {
    Bye,
    /// O: ask for a person, which is a call to the talk service.
    Operator,
    Send {
        kind: message::Type,
        to: String,
        at: String,
    },
    Read {
        which: Selection,
    },
    Kill {
        which: Selection,
    },
    Unkill {
        which: Selection,
    },
    Delivered {
        which: Selection,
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
        to: String,
    },
    /// A selection command: worth the selection it names.
    Select(Selection),
    Date {
        days: i64,
    },
    Name(Option<String>),
    HomeBbs(Option<String>),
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
        Evaluated::text(format!("{what} is not set\n"))
    } else {
        Evaluated::text(format!("{what} is {value}\n"))
    }
}

fn store_error(e: crate::store::StoreError) -> Diagnostic {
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
    At(String),
    Zip(String),
    Home(String),
    Nobody,
}

fn lookup(bound: &Invocation<'_>) -> Result<Lookup, Diagnostic> {
    if let Some(Value::Word(bbs)) = bound.qual("at")? {
        return Ok(Lookup::At(bbs.to_ascii_uppercase()));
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
            Some(Value::Word(word)) => Some(word.to_ascii_uppercase()),
            _ => None,
        };
        narrow(Selection::Bulletins(category));
    }
    if let Some(Value::Station(id)) = bound.qual("to")? {
        narrow(Selection::To(id.to_string()));
    }
    if let Some(Value::Station(id)) = bound.qual("from")? {
        narrow(Selection::From(id.to_string()));
    }
    if let Some(Value::Word(bbs)) = bound.qual("at")? {
        narrow(Selection::At(bbs.to_ascii_uppercase()));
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

/// The date declared as `name`, this year when the user gave none.
fn date(bound: &Invocation<'_>, name: &str) -> Result<jiff::civil::Date, Diagnostic> {
    let bad = |got: String| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: name.to_owned(),
        expected: ValueType::Date.expected().to_owned(),
        got,
    };
    let Value::Date(DateSpec { year, month, day }) = bound.required(name)? else {
        return Err(bad(bound.required(name)?.to_string()));
    };
    let year = year.map_or_else(|| jiff::Zoned::now().year(), |y| y);
    jiff::civil::Date::new(year, *month as i8, *day as i8)
        .map_err(|_| bad(format!("{:02}{:02}", month, day)))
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
fn route(bound: &Invocation<'_>) -> Result<String, Diagnostic> {
    match bound.text_opt("route")? {
        None => Ok(String::new()),
        Some(route) => match route.trim().strip_prefix('@') {
            Some(at) => Ok(at.trim().to_ascii_uppercase()),
            None => Err(Diagnostic::Usage(bound.verb.usage())),
        },
    }
}

/// The messages a selection means, as ids: numbers as given, so a
/// message that is not there or not the user's is answered for by
/// number; anything else as the store answers it.
fn chosen(bbs: &Bbs, which: &Selection) -> Result<Vec<message::Id>, Diagnostic> {
    match which {
        Selection::Ids(ids) => Ok(ids.clone()),
        other => Ok(bbs.select(other).map_err(store_error)?.into_iter().map(|h| h.id).collect()),
    }
}

impl BbsCommands {
    fn perform(self, bbs: &mut Bbs, state: &State) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::SetPassword(_) => Evaluated::text("Password updated.\n".to_owned()),
            Self::Bye => Ok(Evaluated::then(Control::Exit)),
            Self::Operator => {
                let Some(dst) = bbs.talks_at().cloned() else {
                    return Evaluated::text(
                        "*** Nobody to talk to here.  Leave mail instead.\n".to_owned(),
                    );
                };
                // The BBS reaches the talk service as a client, over
                // the loopback, rather than keeping a second copy of
                // it: naming no port is what says the engine serves
                // the call here.  Whether anyone answers is the talk
                // service's to say, not the BBS's to guess.
                let endpoint = crate::core::transport::Endpoint::Ax25 {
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
            Self::Send { kind, to, at } => {
                bbs.compose(kind, to, at);
                Ok(Evaluated::nothing())
            }
            Self::Read { which } => {
                let ids = chosen(bbs, &which)?;
                if ids.is_empty() {
                    return Evaluated::text("No messages.\n".to_owned());
                }
                let mut out = String::new();
                for id in ids {
                    out.push_str(&format::format_message(&bbs.read(id).map_err(store_error)?));
                }
                Evaluated::text(out)
            }
            Self::Kill { which } => {
                let ids = chosen(bbs, &which)?;
                if ids.is_empty() {
                    return Evaluated::text("No messages.\n".to_owned());
                }
                let mut out = String::new();
                for id in ids {
                    out.push_str(&format::format_kill_result(&bbs.kill(id).map_err(store_error)?));
                }
                Evaluated::text(out)
            }
            Self::Unkill { which } => {
                let ids = chosen(bbs, &which)?;
                if ids.is_empty() {
                    return Evaluated::text("No messages.\n".to_owned());
                }
                let mut out = String::new();
                for id in ids {
                    match bbs.unkill(id).map_err(store_error)? {
                        UnkillResult::Unkilled(id) => {
                            let _ = writeln!(out, "Message {id} restored.");
                        }
                        UnkillResult::NotYours => {
                            out.push_str("Not authorized to restore this message.\n")
                        }
                    }
                }
                Evaluated::text(out)
            }
            Self::Delivered { which } => {
                let ids = chosen(bbs, &which)?;
                if ids.is_empty() {
                    return Evaluated::text("No messages.\n".to_owned());
                }
                let mut out = String::new();
                for id in ids {
                    match bbs.deliver(id).map_err(store_error)? {
                        DeliverResult::Delivered(id) => {
                            let _ = writeln!(out, "Message {id} delivered.");
                        }
                        DeliverResult::NotYours => {
                            out.push_str("Not authorized to deliver this message.\n")
                        }
                        DeliverResult::NotTraffic => {
                            let _ = writeln!(out, "Message {id} is not traffic.");
                        }
                    }
                }
                Evaluated::text(out)
            }
            Self::List { which } => {
                let headers = bbs.list(&which).map_err(store_error)?;
                Ok(Evaluated::value(Value::MsgList(Selection::Listed(headers))))
            }
            Self::Categories => {
                let categories = bbs.categories().map_err(store_error)?;
                if categories.is_empty() {
                    return Evaluated::text("No bulletins.\n".to_owned());
                }
                let mut out = String::new();
                for (category, count) in categories {
                    let _ = writeln!(out, "{category:<10} {count:>5}");
                }
                Evaluated::text(out)
            }
            Self::Reply { which } => {
                let Some(id) = chosen(bbs, &which)?.into_iter().next() else {
                    return Evaluated::text("No messages.\n".to_owned());
                };
                match bbs.reply_to(id).map_err(store_error)? {
                    Taken::Got(composing) => Evaluated::text(format!(
                        "Reply to {} -- Subject: {}\n",
                        composing.to,
                        composing.subject.unwrap_or_default()
                    )),
                    Taken::NotFound => Evaluated::text("No such message.\n".to_owned()),
                    Taken::NotYours => Evaluated::text("That message is not yours.\n".to_owned()),
                }
            }
            Self::Copy { which, to } => {
                let ids = chosen(bbs, &which)?;
                if ids.is_empty() {
                    return Evaluated::text("No messages.\n".to_owned());
                }
                let mut out = String::new();
                for id in ids {
                    let said = match bbs.copy_to(id, &to) {
                        Ok(Taken::Got(sent)) => format::format_send_result(&sent),
                        Ok(Taken::NotFound) => "No such message.\n".to_owned(),
                        Ok(Taken::NotYours) => "That message is not yours.\n".to_owned(),
                        Err(e) => {
                            log::error!("BBS copy: {e}");
                            "System error, please try again.\n".to_owned()
                        }
                    };
                    out.push_str(&said);
                }
                Evaluated::text(out)
            }
            Self::Info(lookup) => {
                use crate::store::Query;
                let by = |query: Query| bbs.known_by(&query).map_err(store_error);
                let (found, nobody) = match lookup {
                    Lookup::Nobody => return Evaluated::text("Who?\n".to_owned()),
                    Lookup::Operator(operator) => (
                        bbs.known(&operator)
                            .map_err(store_error)?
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
                    return Evaluated::text(if bbs.white_pages_enabled() {
                        format!("{nobody}.\n")
                    } else {
                        format!("{nobody}, and the White Pages is not enabled.\n")
                    });
                }
                Evaluated::text(format::format_known(&found))
            }
            Self::Select(which) => Ok(Evaluated::value(Value::MsgList(which))),
            Self::Date { days } => {
                let date =
                    jiff::Zoned::now().date().checked_add(jiff::Span::new().days(days)).map_err(
                        |e| Diagnostic::Malformed { verb: "DATE".to_owned(), what: e.to_string() },
                    )?;
                Ok(Evaluated::value(Value::Date(DateSpec {
                    year: Some(date.year()),
                    month: date.month() as u8,
                    day: date.day() as u8,
                })))
            }
            Self::Node => Ok(Evaluated::then(Control::Transition(Next::Node))),
            Self::Chat => Ok(Evaluated::then(Control::Transition(Next::Chat))),
            Self::Version => Evaluated::text(crate::apps::commands::cmd_version()),
            Self::Users => {
                let Some(sessions) = state.sessions() else {
                    return Evaluated::text("No sessions.\n".to_owned());
                };
                Evaluated::text(crate::apps::format::ResponseFormat::format(
                    &crate::apps::commands::query_users(&sessions),
                ))
            }
            Self::Name(Some(name)) => {
                bbs.set_name(&name).map_err(store_error)?;
                Evaluated::text("Name updated.\n".to_owned())
            }
            Self::Name(None) => current("Name", &bbs.view_profile().map_err(store_error)?.name),
            Self::HomeBbs(Some(home)) => {
                bbs.set_homebbs(&home).map_err(store_error)?;
                Evaluated::text("HomeBBS updated.\n".to_owned())
            }
            Self::HomeBbs(None) => {
                current("HomeBBS", &bbs.view_profile().map_err(store_error)?.homebbs)
            }
            Self::Qth(Some(qth)) => {
                bbs.set_qth(&qth).map_err(store_error)?;
                Evaluated::text("QTH updated.\n".to_owned())
            }
            Self::Qth(None) => current("QTH", &bbs.view_profile().map_err(store_error)?.qth),
            Self::Zip(Some(zip)) => {
                bbs.set_zip(&zip).map_err(store_error)?;
                Evaluated::text("ZIP updated.\n".to_owned())
            }
            Self::Zip(None) => current("ZIP", &bbs.view_profile().map_err(store_error)?.zip),
            Self::Profile => {
                Evaluated::text(format::format_profile(&bbs.view_profile().map_err(store_error)?))
            }
            Self::Download { file } => {
                Evaluated::text(format!("DIDADIT download '{file}' not yet implemented.\n"))
            }
            Self::Upload => Evaluated::text("DIDADIT upload not yet implemented.\n".to_owned()),
        }
    }
}

impl Bound for BbsCommands {
    const NAME: &'static str = "BbsCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        let call = |bound: &Invocation<'_>| bound.station("call").map(|id| id.to_string());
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
                to: bound.word("to")?.to_ascii_uppercase(),
                at: route(bound)?,
            },
            "read" => Self::Read { which: selection(bound, "which")? },
            "kill" => Self::Kill { which: selection(bound, "which")? },
            "unkill" => Self::Unkill { which: selection(bound, "which")? },
            "delivered" => Self::Delivered { which: selection(bound, "which")? },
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
            "since" => Self::Select(Selection::Since(date(bound, "date")?)),
            "date" => Self::Date { days: bound.int_opt("days")?.unwrap_or(0) },
            "from" => Self::Select(Selection::From(call(bound)?)),
            "to" => Self::Select(Selection::To(call(bound)?)),
            "at" => Self::Select(Selection::At(bound.word("bbs")?.to_ascii_uppercase())),
            "bulletins" => Self::Select(Selection::Bulletins(
                bound.word_opt("category")?.map(|c| c.to_ascii_uppercase()),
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
            "homebbs" => Self::HomeBbs(bound.word_opt("bbs")?),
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
    identity: crate::identity::Local,
}

impl BbsContext {
    pub(crate) fn new(bbs: Arc<Mutex<Bbs>>, identity: crate::identity::Local) -> Self {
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
            let operator = context
                .bbs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .operator()
                .clone();
            context.identity.set_password(&operator, password).await.map_err(|e| {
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
        assert_eq!(defs.command("r").unwrap().usage(), "R[EAD] which");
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
        assert_eq!(bound("r 42"), BbsCommands::Read { which: ids(&[42]) });
        assert_eq!(bound("k 1-3,7"), BbsCommands::Kill { which: ids(&[1, 2, 3, 7]) });
        assert_eq!(bound("unk 4"), BbsCommands::Unkill { which: ids(&[4]) });
        assert_eq!(bound("deliv 5"), BbsCommands::Delivered { which: ids(&[5]) });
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
        assert_eq!(bound("l@ noam"), BbsCommands::List { which: Selection::At("NOAM".into()) });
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
            BbsCommands::Select(Selection::Since(jiff::civil::Date::new(2026, 9, 1).unwrap()))
        );
        assert_eq!(bound("from w1aw"), BbsCommands::Select(Selection::From("W1AW".into())));
        assert_eq!(bound("at noam"), BbsCommands::Select(Selection::At("NOAM".into())));
        assert_eq!(
            bound("SB wx @ noam"),
            BbsCommands::Send { kind: message::Type::Bulletin, to: "WX".into(), at: "NOAM".into() }
        );
        assert_eq!(
            bound("s vk2dot"),
            BbsCommands::Send {
                kind: message::Type::Personal,
                to: "VK2DOT".into(),
                at: String::new()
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
        assert_eq!(bound("i@ w1aw"), BbsCommands::Info(Lookup::At("W1AW".into())));
        assert_eq!(bound("iz 06111"), BbsCommands::Info(Lookup::Zip("06111".into())));
        assert_eq!(bound("ih noam"), BbsCommands::Info(Lookup::Home("NOAM".into())));
        assert_eq!(bound("info"), BbsCommands::Info(Lookup::Nobody));
        assert_eq!(bound("sr 7"), BbsCommands::Reply { which: ids(&[7]) });
        assert_eq!(
            bound("sc 7 VK2DOT"),
            BbsCommands::Copy { which: ids(&[7]), to: "VK2DOT".to_owned() }
        );
    }
}
