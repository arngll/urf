// SPDX-License-Identifier: ISC

use std::collections::HashSet;

use jiff::Timestamp;
use messagesd_client::message;
use urf::mail::BbsConfig;
use urf::mail::message::Id;
use urf::station;

/// The moment every test BBS believes it is.
pub const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

pub fn bbs_config() -> BbsConfig {
    BbsConfig {
        operator: None,
        data_dir: std::path::PathBuf::new(),
        otp_keyphrase: None,
        session_timeout: std::time::Duration::from_secs(300),
        isp_gateway: false,
    }
}

pub fn forward_for(messages: &message::Handle) -> messagesd_client::forward::Handle {
    let (commands, received) = tokio::sync::mpsc::channel(16);
    tokio::spawn(scheduling(messages.clone(), received));
    messagesd_client::forward::Handle::new(commands)
}

fn w1aw() -> station::Id {
    station::Id::try_from("W1AW").unwrap()
}

fn partner() -> urf::config::ForwardRemoteConfig {
    urf::config::ForwardRemoteConfig {
        to_calls: vec!["W1AW".into()],
        ..urf::config::ForwardRemoteConfig::new(w1aw())
    }
}

async fn queued_for(messages: &message::Handle, ids: &[Id]) -> messagesd_client::forward::Queuing {
    use messagesd_client::forward::Queued;
    let now = jiff::Timestamp::constant(1_700_000_000, 0);
    let mut queued = Vec::new();
    for &id in ids {
        queued.push(match messages.get_header(id, message::Requester::Station).await {
            Ok(Some(header)) if !header.killed => {
                let _ = messages.enqueue_for_remotes(id, &[w1aw()], now).await;
                Queued::Queued(id)
            }
            _ => Queued::NotFound(id),
        });
    }
    messagesd_client::forward::Queuing::Queued(queued)
}

async fn routed(messages: &message::Handle, considered: &mut HashSet<Id>) -> usize {
    let mut unrouted = messages.all_headers().await.unwrap_or_default();
    unrouted.retain(|header| considered.insert(header.id));
    for header in &unrouted {
        if header.dst.columns().to.eq_ignore_ascii_case("W1AW") {
            let _ = messages.enqueue_for_remotes(header.id, &[w1aw()], NOW).await;
        }
    }
    unrouted.len()
}

async fn scheduling(
    messages: message::Handle,
    mut received_commands: tokio::sync::mpsc::Receiver<messagesd_client::forward::Command>,
) {
    use messagesd_client::forward::Command;
    use urf_forward::fbb::proposal::Disposition;
    let mut considered = HashSet::new();
    while let Some(command) = received_commands.recv().await {
        match command {
            Command::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(super::stored(&messages, delivery).await);
            }
            Command::Dispositions { proposals, reply } => {
                let stored = messages.all_headers().await.unwrap_or_default();
                let decided = proposals
                    .iter()
                    .map(|proposal| {
                        if stored.iter().any(|header| header.bid == *proposal.bid()) {
                            Disposition::Reject
                        } else {
                            Disposition::Accept
                        }
                    })
                    .collect();
                let _ = reply.send(Ok(decided));
            }
            Command::RoutePending { reply } => {
                let _ = reply.send(Ok(routed(&messages, &mut considered).await));
            }
            Command::Reroute { reply } => {
                let _ = reply.send(Ok(routed(&messages, &mut considered).await));
            }
            Command::TxQueue { reply, .. } => {
                let _ = reply.send(Ok(Vec::new()));
            }
            Command::Partner { remote, reply } => {
                let partner = if remote == w1aw() {
                    let queued = messages.pending_for_remote(&remote).await;
                    Some(messagesd_client::forward::Partner {
                        config: std::sync::Arc::new(partner()),
                        queued: queued.map_or(0, |p| p.len()),
                    })
                } else {
                    None
                };
                let _ = reply.send(Ok(partner));
            }
            Command::Partners { reply } => {
                let _ = reply.send(Ok(Vec::new()));
            }
            Command::Offer { remote, reply } => {
                let offer =
                    (remote == w1aw()).then(|| urf_forward::fbb::sid::Offer::to(Some(&partner())));
                let _ = reply.send(Ok(offer));
            }
            Command::ForwardNow { remote, reply } => {
                let called = if remote == w1aw() {
                    messagesd_client::forward::Called::Started
                } else {
                    messagesd_client::forward::Called::NotAPartner
                };
                let _ = reply.send(Ok(called));
            }
            Command::QueueFor { remote, msg_ids, reply } => {
                let queuing = if remote == w1aw() {
                    queued_for(&messages, &msg_ids).await
                } else {
                    messagesd_client::forward::Queuing::NotAPartner
                };
                let _ = reply.send(Ok(queuing));
            }
            Command::RunHousekeeping { reply } => {
                let _ = reply.send(Ok(messagesd_client::forward::HousekeepingResult::default()));
            }
            Command::ConfirmSent { reply, .. }
            | Command::Reached { reply, .. }
            | Command::SessionEnded { reply, .. }
            | Command::RunQueue { reply, .. }
            | Command::StopForwarding { reply } => {
                let _ = reply.send(Ok(()));
            }
            Command::PlaceCalls { .. } => {}
        }
    }
}
