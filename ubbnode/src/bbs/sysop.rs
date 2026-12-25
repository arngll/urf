// SPDX-License-Identifier: ISC

//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::definitions::Binding;
use crate::definitions::parsed_once;

use crate::definitions::Diagnostic;

use crate::definitions::Invocation;

use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::session::State;
use messagesd_client::forward::Called;
use messagesd_client::forward::Queued;
use messagesd_client::forward::Queuing;
use messagesd_client::message::Requester;
use urf::store::StoreError;
use urf::types::message;
use urf::types::message::Selection;
use urf::types::station;

use super::commands::{chosen_all, each_chosen, store_error};
use super::session::Bbs;
use super::{Holding, format};

pub(crate) const DEFINITIONS: &str = include_str!("definitions/sysop.kdl");

parsed_once! { pub(crate) fn definitions() -> Binding<BbsSysopCommands> = DEFINITIONS; }

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BbsSysopCommands {
    Hold(Vec<Selection>),
    Unhold(Vec<Selection>),
    ForwardNow(station::Id),
    QueueFor(station::Id, Vec<Selection>),
    Reroute,
}

const WHICH: &[Reads] = &[Reads::required("which", ValueType::MsgList)];

const SIGNATURES: &[Signature] = &[
    Signature { operation: "hold", params: WHICH, quals: &[] },
    Signature { operation: "unhold", params: WHICH, quals: &[] },
    Signature { operation: "reroute", params: &[], quals: &[] },
    Signature {
        operation: "fwd",
        params: &[
            Reads::required("partner", ValueType::Station),
            Reads::required("action", ValueType::Word),
            Reads::optional("which", ValueType::MsgList),
        ],
        quals: &[],
    },
];

fn fwd(bound: &Invocation<'_>) -> Result<BbsSysopCommands, Diagnostic> {
    let partner = bound.station("partner")?;
    let which = bound.msg_lists("which")?;
    match (bound.word("action")?.to_ascii_lowercase().as_str(), which.is_empty()) {
        ("now", true) => Ok(BbsSysopCommands::ForwardNow(partner)),
        ("send", false) => Ok(BbsSysopCommands::QueueFor(partner, which)),
        _ => Err(Diagnostic::Usage(bound.verb.usage())),
    }
}

impl Bound for BbsSysopCommands {
    const NAME: &'static str = "BbsSysopCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "hold" => Ok(Self::Hold(bound.msg_lists("which")?)),
            "unhold" => Ok(Self::Unhold(bound.msg_lists("which")?)),
            "fwd" => fwd(bound),
            "reroute" => Ok(Self::Reroute),
            other => Err(Diagnostic::Unknown(other.to_owned())),
        }
    }
}

async fn forward_now(
    forward: messagesd_client::forward::Handle,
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

async fn queue_for(
    forward: messagesd_client::forward::Handle,
    partner: &station::Id,
    chosen: Vec<(String, Option<message::Id>)>,
) -> Result<Evaluated, Diagnostic> {
    if chosen.is_empty() {
        return Ok(Evaluated::text("No messages.\n".to_owned()));
    }
    let ids = chosen.iter().filter_map(|(_, id)| *id).collect();
    let said = match forward.queue_for(partner, ids).await {
        Ok(Queuing::NotAPartner) => format!("BBS {partner} not found\n"),
        Ok(Queuing::Queued(queued)) => chosen
            .iter()
            .map(|(name, id)| match id {
                Some(id) if queued.contains(&Queued::Queued(*id)) => {
                    format!("Message {name} queued for {partner}\n")
                }
                _ => format!("Message {name} not found\n"),
            })
            .collect(),
        Err(e) => format!("*** FWD: {e}\n"),
    };
    Ok(Evaluated::text(said))
}

fn chosen_ids(
    bbs: &Bbs,
    which: &[Selection],
    requester: Requester,
) -> Result<Vec<(String, Option<message::Id>)>, Diagnostic> {
    let identified = |name: message::Name| {
        let header = bbs.mail.messages.get_named(&name, requester).map_err(|e| store_error(&e))?;
        Ok((name.shown_to(bbs.user()), header.map(|header| header.id)))
    };
    chosen_all(bbs, which, requester)?.into_iter().map(identified).collect()
}

fn shown(held: Result<Holding, StoreError>, name: &str) -> Result<String, Diagnostic> {
    held.map(|holding| format::format_holding(holding, name)).map_err(|e| store_error(&e))
}

#[async_trait]
impl Commands for BbsSysopCommands {
    type Context = Arc<Mutex<Bbs>>;

    async fn run(
        self,
        context: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        let bbs = || context.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let requester = bbs().requester(state.proven);
        match self {
            Self::Hold(which) => {
                let bbs = bbs();
                each_chosen(&bbs, &which, requester, |name, as_shown| {
                    shown(bbs.mail.messages.hold_message(name.clone(), requester), as_shown)
                })
            }
            Self::Unhold(which) => {
                let bbs = bbs();
                each_chosen(&bbs, &which, requester, |name, as_shown| {
                    shown(bbs.mail.messages.unhold_message(name.clone(), requester), as_shown)
                })
            }
            Self::ForwardNow(partner) => {
                let forward = bbs().mail.forward.clone();
                forward_now(forward, &partner).await
            }
            Self::Reroute => {
                let forward = bbs().mail.forward.clone();
                Ok(Evaluated::text(match forward.reroute().await {
                    Ok(_) => "Ok\n".to_owned(),
                    Err(e) => format!("*** REROUTEMSGS: {e}\n"),
                }))
            }
            Self::QueueFor(partner, which) => {
                let (forward, chosen) = {
                    let bbs = bbs();
                    (bbs.mail.forward.clone(), chosen_ids(&bbs, &which, requester)?)
                };
                queue_for(forward, &partner, chosen).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::Definitions;

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("BbsSysopCommands"));
        assert_eq!(defs.aligned_with(BbsSysopCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["HOLD", "UNHOLD", "FWD", "REROUTEMSGS"]);
        assert_eq!(defs.abbrev("UH"), Some("unhold"));
        assert!(defs.command("ho").is_none(), "HO stays HOMEBBS's");
        assert!(defs.help().iter().all(|e| e.category == "Sysop" || e.category == "Abbreviations"));
    }
}
