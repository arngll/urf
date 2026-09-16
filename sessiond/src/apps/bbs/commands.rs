// SPDX-License-Identifier: MIT
// Copyright 2026 The ubpq-rs authors

//! The BBS's commands as a typed set: what each definition in
//! `definitions/bbs.kdl` is bound to, and what running it does to
//! the controller.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::sync::{Arc, Mutex};

use super::controller::Bbs;
use super::format;
use crate::apps::command::definitions::{Diagnostic, Invocation, Value, ValueType};
use crate::apps::command::eval::{
    Bound, BoxFuture, Commands, Control, Evaluated, Reads, Signature,
};
use crate::apps::session::State;
use crate::types::{message, station};

/// How many messages LIST shows when not told.
const PAGE: usize = 20;

/// What the BBS does, one variant per operation its definitions name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BbsCommands {
    Bye,
    Send { kind: message::Type, to: String, at: String },
    Read { n: message::Id },
    Kill { n: message::Id },
    List { count: Option<usize>, mine: bool, new: bool },
    ListBulletins { category: Option<String> },
    ListTo { call: station::Id },
    SetName(String),
    SetHomeBbs(String),
    SetQth(String),
    SetZip(String),
    SetPassword(String),
    Profile,
    Download { file: String },
    Upload,
}

const N: &[Reads] = &[Reads::required("n", ValueType::Int)];

const SIGNATURES: &[Signature] = &[
    Signature { operation: "bye", params: &[], quals: &[] },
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
    Signature { operation: "read", params: N, quals: &[] },
    Signature { operation: "kill", params: N, quals: &[] },
    Signature {
        operation: "list",
        params: &[Reads::optional("count", ValueType::Int)],
        quals: &[Reads::optional("mine", ValueType::Bool), Reads::optional("new", ValueType::Bool)],
    },
    Signature {
        operation: "list-bulletins",
        params: &[Reads::optional("category", ValueType::Word)],
        quals: &[],
    },
    Signature {
        operation: "list-to",
        params: &[Reads::required("call", ValueType::Callsign)],
        quals: &[],
    },
    Signature {
        operation: "name",
        params: &[Reads::required("name", ValueType::Text)],
        quals: &[],
    },
    Signature {
        operation: "homebbs",
        params: &[Reads::required("bbs", ValueType::Word)],
        quals: &[],
    },
    Signature {
        operation: "qth",
        params: &[Reads::required("location", ValueType::Text)],
        quals: &[],
    },
    Signature { operation: "zip", params: &[Reads::required("code", ValueType::Word)], quals: &[] },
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

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

fn store_error(e: crate::store::StoreError) -> Diagnostic {
    log::error!("BBS store error: {e}");
    Diagnostic::Malformed {
        verb: "BBS".to_owned(),
        what: "system error, please try again".to_owned(),
    }
}

fn message_id(bound: &Invocation<'_>) -> Result<message::Id, Diagnostic> {
    let n = bound.int("n")?;
    u32::try_from(n).map(message::Id).map_err(|_| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "n".to_owned(),
        expected: "a message number".to_owned(),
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

impl BbsCommands {
    fn perform(self, bbs: &mut Bbs) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Bye => Ok(Evaluated::then(Control::Exit)),
            Self::Send { kind, to, at } => {
                bbs.compose(kind, to, at);
                text("Subject:\n".to_owned())
            }
            Self::Read { n } => text(format::format_message(&bbs.read(n).map_err(store_error)?)),
            Self::Kill { n } => {
                text(format::format_kill_result(&bbs.kill(n).map_err(store_error)?))
            }
            Self::List { count, mine, new } => {
                let headers = if mine {
                    bbs.list_mine()
                } else if new {
                    bbs.list_new()
                } else {
                    bbs.list_all(count.unwrap_or(PAGE))
                };
                text(format::format_message_list(&headers.map_err(store_error)?))
            }
            Self::ListBulletins { category } => text(format::format_message_list(
                &bbs.list_bulletins(category.as_deref().unwrap_or("")).map_err(store_error)?,
            )),
            Self::ListTo { call } => text(format::format_message_list(
                &bbs.list_to(&call.to_string()).map_err(store_error)?,
            )),
            Self::SetName(name) => {
                bbs.set_name(&name).map_err(store_error)?;
                text("Name updated.\n".to_owned())
            }
            Self::SetHomeBbs(home) => {
                bbs.set_homebbs(&home).map_err(store_error)?;
                text("HomeBBS updated.\n".to_owned())
            }
            Self::SetQth(qth) => {
                bbs.set_qth(&qth).map_err(store_error)?;
                text("QTH updated.\n".to_owned())
            }
            Self::SetZip(zip) => {
                bbs.set_zip(&zip).map_err(store_error)?;
                text("ZIP updated.\n".to_owned())
            }
            Self::SetPassword(password) => {
                bbs.set_password(&password).map_err(store_error)?;
                text("Password updated.\n".to_owned())
            }
            Self::Profile => {
                text(format::format_profile(&bbs.view_profile().map_err(store_error)?))
            }
            Self::Download { file } => {
                text(format!("DIDADIT download '{file}' not yet implemented.\n"))
            }
            Self::Upload => text("DIDADIT upload not yet implemented.\n".to_owned()),
        }
    }
}

impl Bound for BbsCommands {
    const NAME: &'static str = "BbsCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        Ok(match operation {
            "bye" => Self::Bye,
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
            "read" => Self::Read { n: message_id(bound)? },
            "kill" => Self::Kill { n: message_id(bound)? },
            "list" => Self::List {
                count: bound.int_opt("count")?.map(|n| n as usize),
                mine: bound.flag("mine")?,
                new: bound.flag("new")?,
            },
            "list-bulletins" => Self::ListBulletins { category: bound.word_opt("category")? },
            "list-to" => Self::ListTo { call: bound.callsign("call")? },
            "name" => Self::SetName(bound.text("name")?),
            "homebbs" => Self::SetHomeBbs(bound.word("bbs")?),
            "qth" => Self::SetQth(bound.text("location")?),
            "zip" => Self::SetZip(bound.word("code")?),
            "password" => Self::SetPassword(bound.text("password")?),
            "profile" => Self::Profile,
            "download" => Self::Download { file: bound.word("file")? },
            "upload" => Self::Upload,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

impl Commands for BbsCommands {
    type Context = Arc<Mutex<Bbs>>;

    fn run<'a>(
        self,
        context: &'a mut Self::Context,
        _state: &'a mut State,
    ) -> BoxFuture<'a, Result<Evaluated, Diagnostic>> {
        let result = self.perform(&mut context.lock().unwrap_or_else(|e| e.into_inner()));
        Box::pin(async move { result })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::Definitions;
    use crate::apps::command::read::{self, Form};

    const BBS: &str = include_str!("definitions/bbs.kdl");

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        assert_eq!(Definitions::parse(BBS).unwrap().binds(), Some("BbsCommands"));
        let defs = Definitions::parse(BBS).unwrap();
        assert_eq!(defs.aligned_with(BbsCommands::signatures()), Ok(()));
        let quit = defs.command("q").unwrap();
        assert_eq!(quit.bind, "bye");
        assert_eq!(defs.command("lb").unwrap().bind, "list-bulletins");
        assert_eq!(defs.command("na").unwrap().bind, "name");
    }

    #[test]
    fn a_misaligned_definition_is_named_precisely() {
        let listed =
            |kdl: &str| Definitions::parse(kdl).unwrap().aligned_with(BbsCommands::signatures());
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"id\" type=\"int\" } }"),
            Err("operation read reads parameter n, which READ does not declare".to_owned())
        );
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"n\" type=\"word\" } }"),
            Err("operation read reads parameter n as int, but READ declares it word".to_owned())
        );
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"n\" type=\"int\" min=0 } }"),
            Err("operation read reads parameter n as int, but READ declares it optional int"
                .to_owned())
        );
        assert_eq!(
            listed(
                "command \"r*ead\" help=\"Read\" { args { param \"n\" type=\"int\"; qual \"all\" type=\"bool\" } }"
            ),
            Err("READ declares qualifier ALL, which operation read does not read".to_owned())
        );
        assert_eq!(
            listed("command \"x*yz\" help=\"X\""),
            Err("XYZ binds operation xyz, which the set does not have".to_owned())
        );
        assert_eq!(
            listed("command \"r*ead\" help=\"Read\" { args { param \"n\" type=\"int\" } }"),
            Err("operation bye is bound by no command".to_owned())
        );
    }

    fn bound(line: &str) -> BbsCommands {
        let defs = Definitions::parse(BBS).unwrap();
        let Form::Call(call) = read::read(line, &defs).unwrap() else { panic!("a call") };
        let bound = defs.resolve(line).unwrap();
        assert_eq!(bound.verb.name, call.verb.name);
        BbsCommands::bind(&bound.verb.bind, &bound).unwrap()
    }

    #[test]
    fn a_call_binds_to_its_typed_command() {
        assert_eq!(bound("r 42"), BbsCommands::Read { n: message::Id(42) });
        assert_eq!(bound("q"), BbsCommands::Bye);
        assert_eq!(bound("l"), BbsCommands::List { count: None, mine: false, new: false });
        assert_eq!(bound("l 5"), BbsCommands::List { count: Some(5), mine: false, new: false });
        assert_eq!(bound("LM"), BbsCommands::List { count: None, mine: true, new: false });
        assert_eq!(bound("lb"), BbsCommands::ListBulletins { category: None });
        assert_eq!(bound("lb WX"), BbsCommands::ListBulletins { category: Some("WX".into()) });
        assert_eq!(
            bound("lt vk2dot"),
            BbsCommands::ListTo { call: station::Id::parse("VK2DOT").unwrap() }
        );
        assert_eq!(
            bound("SB wx @ noam"),
            BbsCommands::Send { kind: message::Type::Bulletin, to: "WX".into(), at: "NOAM".into() }
        );
        assert_eq!(
            bound("s vk2dot"),
            BbsCommands::Send { kind: message::Type::Personal, to: "VK2DOT".into(), at: "".into() }
        );
        assert_eq!(
            bound("st w1aw @noam"),
            BbsCommands::Send {
                kind: message::Type::Traffic,
                to: "W1AW".into(),
                at: "NOAM".into()
            }
        );
        assert_eq!(bound("na John Smith"), BbsCommands::SetName("John Smith".into()));
        assert_eq!(
            bound("ho vk2rza.nsw.aus.oc"),
            BbsCommands::SetHomeBbs("vk2rza.nsw.aus.oc".into())
        );
        assert_eq!(bound("dd notes.txt"), BbsCommands::Download { file: "notes.txt".into() });
        let defs = Definitions::parse(BBS).unwrap();
        let bad = defs.resolve("s vk2dot noam").unwrap();
        assert_eq!(
            BbsCommands::bind("send", &bad).unwrap_err().to_string(),
            "*** Usage: S[END] to [route] [/PE[RSONAL]] [/BU[LLETIN]] [/TR[AFFIC]]"
        );
    }
}
