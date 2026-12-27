// SPDX-License-Identifier: ISC

//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use async_trait::async_trait;
use bstr::BString;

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
use messagesd_client::{Error, Refusal};
use urf::station;
use urf_mail::message;
use urf_mail::message::Selection;
use urf_mail::octets;

use super::commands::{Chosen, chosen_all, each_chosen, store_error};
use super::format;
use super::format::Command;
use super::session::Bbs;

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
    match (&bound.word("action")?.to_ascii_lowercase()[..], which.is_empty()) {
        (b"now", true) => Ok(BbsSysopCommands::ForwardNow(partner)),
        (b"send", false) => Ok(BbsSysopCommands::QueueFor(partner, which)),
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
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

async fn forward_now(
    forward: &messagesd_client::forward::Handle,
    partner: &station::Id,
) -> Result<Evaluated, Diagnostic> {
    let said = match forward.forward_now(partner).await {
        Ok(Called::Started) => "Forwarding Started\n".to_owned(),
        Ok(Called::AlreadyForwarding) => "Already Connected\n".to_owned(),
        Ok(Called::NotAPartner) => format!("BBS {partner} not found\n"),
        Ok(Called::Failed(why)) => format!("Start Forwarding failed: {why}\n"),
        Err(e) => format!("*** FWD: {e}\n"),
    };
    Ok(Evaluated::text(said))
}

async fn queue_for(
    forward: &messagesd_client::forward::Handle,
    partner: &station::Id,
    chosen: Vec<(Chosen, Option<message::Id>)>,
) -> Result<Evaluated, Diagnostic> {
    if chosen.is_empty() {
        return Ok(Evaluated::text("No messages.\n"));
    }
    let ids = chosen.iter().filter_map(|(_, id)| *id).collect();
    let said = match forward.queue_for(partner, ids).await {
        Ok(Queuing::NotAPartner) => format!("BBS {partner} not found\n").into(),
        Ok(Queuing::Queued(queued)) => {
            let line = |(message, id): &(Chosen, Option<message::Id>)| {
                let done = match queued.iter().find(|queued| Some(queued.id()) == *id) {
                    Some(Queued::Queued(_)) => format!(" queued for {partner}\n"),
                    Some(Queued::Unsendable { why, .. }) => {
                        format!(" {why}, so it is not queued for {partner}\n")
                    }
                    Some(Queued::NotFound(_)) | None => {
                        return format::not_found(message.to_bstring());
                    }
                };
                octets::between("Message ", message.to_bstring(), &done)
            };
            BString::from(bstr::concat(chosen.iter().map(line)))
        }
        Err(e) => format!("*** FWD: {e}\n").into(),
    };
    Ok(Evaluated::text(said))
}

async fn chosen_ids(
    bbs: &Bbs,
    which: &[Selection],
    requester: Requester,
) -> Result<Vec<(Chosen, Option<message::Id>)>, Diagnostic> {
    let mut identified = Vec::new();
    for message in chosen_all(bbs, which, requester).await? {
        let id = match &message {
            Chosen::Placed(name) => match bbs.mail.messages.get_named(name, requester).await {
                Ok(header) => Some(header.id),
                Err(Error::Refused(Refusal::NoneAt(_))) => None,
                Err(e) => return Err(store_error(&e)),
            },
            Chosen::NoSuchSerial(_) => None,
        };
        identified.push((message, id));
    }
    Ok(identified)
}

#[async_trait]
impl Commands for BbsSysopCommands {
    type Context = Bbs;

    async fn run(
        self,
        bbs: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        let bbs = &*bbs;
        let requester = bbs.requester(state.proven);
        match self {
            Self::Hold(which) => {
                each_chosen(bbs, &which, requester, |name| async move {
                    match bbs.mail.messages.hold_message(name.clone(), requester).await {
                        Ok(()) => Ok(format::said_of(&name, "held")),
                        Err(why) => format::refused(&why, Command::Hold(&name)),
                    }
                })
                .await
            }
            Self::Unhold(which) => {
                each_chosen(bbs, &which, requester, |name| async move {
                    match bbs.mail.messages.unhold_message(name.clone(), requester).await {
                        Ok(()) => Ok(format::said_of(&name, "Unheld")),
                        Err(why) => format::refused(&why, Command::Unhold(&name)),
                    }
                })
                .await
            }
            Self::ForwardNow(partner) => forward_now(&bbs.mail.forward, &partner).await,
            Self::Reroute => Ok(Evaluated::text(match bbs.mail.forward.reroute().await {
                Ok(_) => "Ok\n".to_owned(),
                Err(e) => format!("*** REROUTEMSGS: {e}\n"),
            })),
            Self::QueueFor(partner, which) => {
                let chosen = chosen_ids(bbs, &which, requester).await?;
                queue_for(&bbs.mail.forward, &partner, chosen).await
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
        assert_eq!(defs.abbrev("UH").unwrap().expansion, "unhold");
        assert!(defs.command("ho").is_none(), "HO stays HOMEBBS's");
        assert!(defs.help().iter().all(|e| e.category == "Sysop" || e.category == "Abbreviations"));
    }
}
