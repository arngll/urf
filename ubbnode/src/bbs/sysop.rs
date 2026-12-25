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
use urf::store::StoreError;
use urf::types::message::Selection;
use urf::types::station;

use super::commands::{Chosen, chosen_all, each_chosen, store_error};
use super::{Bbs, Holding, format};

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
    chosen: Vec<Chosen>,
    viewer: &station::Callsign,
) -> Result<Evaluated, Diagnostic> {
    if chosen.is_empty() {
        return Ok(Evaluated::text("No messages.\n".to_owned()));
    }
    let ids = chosen
        .iter()
        .filter_map(|message| match message {
            Chosen::Found(entry) => Some(entry.header.id),
            Chosen::Absent(_) => None,
        })
        .collect();
    let said = match forward.queue_for(partner, ids).await {
        Ok(Queuing::NotAPartner) => format!("BBS {partner} not found\n"),
        Ok(Queuing::Queued(queued)) => chosen
            .iter()
            .map(|message| match message {
                Chosen::Found(entry) if queued.contains(&Queued::Queued(entry.header.id)) => {
                    format!("Message {} queued for {partner}\n", entry.name.shown_to(viewer))
                }
                Chosen::Found(entry) => absent(&entry.name.shown_to(viewer)),
                Chosen::Absent(name) => absent(&name.shown_to(viewer)),
            })
            .collect(),
        Err(e) => format!("*** FWD: {e}\n"),
    };
    Ok(Evaluated::text(said))
}

fn shown(held: Result<Holding, StoreError>, name: &str) -> Result<String, Diagnostic> {
    held.map(|holding| format::format_holding(holding, name)).map_err(|e| store_error(&e))
}

fn absent(name: &str) -> String {
    format!("Message {name} not found\n")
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
            Self::Hold(which) => each_chosen(&mut bbs(), &which, absent, |bbs, entry, name| {
                shown(bbs.hold(entry.header.id), name)
            }),
            Self::Unhold(which) => each_chosen(&mut bbs(), &which, absent, |bbs, entry, name| {
                shown(bbs.unhold(entry.header.id), name)
            }),
            Self::ForwardNow(partner) => {
                let forward = bbs().forward();
                forward_now(forward, &partner).await
            }
            Self::Reroute => {
                let forward = bbs().forward();
                Ok(Evaluated::text(match forward.reroute().await {
                    Ok(_) => "Ok\n".to_owned(),
                    Err(e) => format!("*** REROUTEMSGS: {e}\n"),
                }))
            }
            Self::QueueFor(partner, which) => {
                let (forward, viewer, chosen) = {
                    let bbs = bbs();
                    (bbs.forward(), *bbs.operator(), chosen_all(&bbs, &which)?)
                };
                queue_for(forward, &partner, chosen, &viewer).await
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
