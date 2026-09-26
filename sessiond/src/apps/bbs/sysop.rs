// SPDX-License-Identifier: MIT

//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::sync::LazyLock;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::apps::command::definitions::{Binding, Diagnostic, Invocation, Value, ValueType};
use crate::apps::command::eval::{Bound, Commands, Evaluated, Reads, Signature};
use crate::apps::session::State;
use crate::core::services::forward::{Called, ForwardHandle};
use crate::store::StoreError;
use crate::types::message::{self, Selection};
use crate::types::station;

use super::commands::{chosen, store_error};
use super::{Bbs, Holding, format};

pub(crate) const DEFINITIONS: &str = include_str!("definitions/sysop.kdl");

pub(crate) fn definitions() -> &'static Binding<BbsSysopCommands> {
    static PARSED: LazyLock<Binding<BbsSysopCommands>> =
        LazyLock::new(|| Binding::compiled_in(DEFINITIONS));
    &PARSED
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BbsSysopCommands {
    Hold(Vec<Selection>),
    Unhold(Vec<Selection>),
    ForwardNow(station::Id),
}

const WHICH: &[Reads] = &[Reads::required("which", ValueType::MsgList)];

const SIGNATURES: &[Signature] = &[
    Signature { operation: "hold", params: WHICH, quals: &[] },
    Signature { operation: "unhold", params: WHICH, quals: &[] },
    Signature {
        operation: "fwd",
        params: &[
            Reads::required("partner", ValueType::Station),
            Reads::required("action", ValueType::Word),
        ],
        quals: &[],
    },
];

fn selections(bound: &Invocation<'_>) -> Result<Vec<Selection>, Diagnostic> {
    bound
        .params_from("which")?
        .iter()
        .map(|value| match value {
            Value::MsgList(which) => Ok(which.clone()),
            other => Err(Diagnostic::BadValue {
                verb: bound.verb.name.clone(),
                place: "which".to_owned(),
                expected: ValueType::MsgList.expected().to_owned(),
                got: other.to_string(),
            }),
        })
        .collect()
}

impl Bound for BbsSysopCommands {
    const NAME: &'static str = "BbsSysopCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "hold" => Ok(Self::Hold(selections(bound)?)),
            "unhold" => Ok(Self::Unhold(selections(bound)?)),
            "fwd" => Ok(Self::ForwardNow(bound.station("partner")?)),
            other => Err(Diagnostic::Unknown(other.to_owned())),
        }
    }
}

async fn forward_now(
    forward: ForwardHandle,
    partner: &station::Id,
) -> Result<Evaluated, Diagnostic> {
    let said = match forward.forward_now(partner).await {
        Ok(Called::Started) => "Forwarding Started\n".to_owned(),
        Ok(Called::AlreadyForwarding) => "Already Connected\n".to_owned(),
        Ok(Called::NotAPartner) => format!("BBS {partner} not found\n"),
        Ok(Called::Failed) => "Start Forwarding failed\n".to_owned(),
        Err(e) => format!("*** FWD: {e}\n"),
    };
    Ok(Evaluated::text(said))
}

fn each(
    bbs: &Bbs,
    which: &[Selection],
    one: impl Fn(&Bbs, message::Id) -> Result<Holding, StoreError>,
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
        out.push_str(&format::format_holding(one(bbs, id).map_err(|e| store_error(&e))?));
    }
    Ok(Evaluated::text(out))
}

#[async_trait]
impl Commands for BbsSysopCommands {
    type Context = Arc<Mutex<Bbs>>;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        let bbs = || context.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match self {
            Self::Hold(which) => each(&bbs(), &which, Bbs::hold),
            Self::Unhold(which) => each(&bbs(), &which, Bbs::unhold),
            Self::ForwardNow(partner) => {
                let forward = bbs().forward();
                forward_now(forward, &partner).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::Definitions;

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("BbsSysopCommands"));
        assert_eq!(defs.aligned_with(BbsSysopCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["HOLD", "UNHOLD", "FWD"]);
        assert_eq!(defs.abbrev("UH"), Some("unhold"));
        assert!(defs.command("ho").is_none(), "HO stays HOMEBBS's");
        assert!(defs.help().iter().all(|e| e.category == "Sysop" || e.category == "Abbreviations"));
    }
}
