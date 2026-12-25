// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use messagesd_client::bbs::{Bbs, Mail};
use messagesd_client::message;
use urf::mail::BbsConfig;
use urf::types::message::Id;
use urf::types::station;
use urf::types::time::Clock;
use userd_client::auth::AuthService;
use userd_client::wp;

pub struct TestBbs {
    pub bbs: Bbs,
    pub messages: message::Handle,
    pub wp: wp::Handle,
    pub auth: AuthService,
}

pub fn bbs(call: &str, sysop: bool, config: BbsConfig) -> TestBbs {
    bbs_over(super::served(), call, sysop, config)
}

pub fn bbs_over(served: super::Served, call: &str, sysop: bool, config: BbsConfig) -> TestBbs {
    let messages = served.client.messages;
    let users = userd::test_util::served().client;
    let bbs = Bbs::new(
        station::Callsign::of(call).unwrap(),
        sysop,
        Mail {
            messages: messages.clone(),
            profiles: users.profiles,
            forward: forward_for(&messages),
            config,
            clock: Clock::fixed(NOW),
        },
    );
    TestBbs { bbs, messages, wp: users.wp, auth: users.auth }
}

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

fn queued_for(messages: &message::Handle, ids: &[Id]) -> messagesd_client::forward::Queuing {
    use messagesd_client::forward::Queued;
    let now = jiff::Timestamp::constant(1_700_000_000, 0);
    let queued = ids
        .iter()
        .map(|&id| match messages.get_header(id, message::Requester::Station) {
            Ok(Some(header)) if !header.killed => {
                let _ = messages.enqueue_for_remotes(id, &[w1aw()], now);
                Queued::Queued(id)
            }
            _ => Queued::NotFound(id),
        })
        .collect();
    messagesd_client::forward::Queuing::Queued(queued)
}

fn routed(messages: &message::Handle) -> usize {
    let unrouted = messages.unrouted().unwrap_or_default();
    for id in &unrouted {
        let to_w1aw = messages
            .get_header(*id, message::Requester::Station)
            .ok()
            .flatten()
            .is_some_and(|header| header.dst.columns().to.eq_ignore_ascii_case("W1AW"));
        let remotes = if to_w1aw { vec![w1aw()] } else { Vec::new() };
        let _ = messages.enqueue_and_mark_routed(
            *id,
            &remotes,
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
    }
    unrouted.len()
}

async fn scheduling(
    messages: message::Handle,
    mut received_commands: tokio::sync::mpsc::Receiver<messagesd_client::forward::Command>,
) {
    use messagesd_client::forward::Command;
    use urf_forward::fbb::proposal::Disposition;
    while let Some(command) = received_commands.recv().await {
        match command {
            Command::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(super::stored(&messages, delivery));
            }
            Command::Dispositions { proposals, reply } => {
                let decided = proposals
                    .iter()
                    .map(|proposal| match messages.has_bid(proposal.bid()) {
                        Ok(true) => Disposition::Reject,
                        _ => Disposition::Accept,
                    })
                    .collect();
                let _ = reply.send(Ok(decided));
            }
            Command::RoutePending { reply } => {
                let _ = reply.send(Ok(routed(&messages)));
            }
            Command::Reroute { reply } => {
                let _ = reply.send(Ok(routed(&messages)));
            }
            Command::TxQueue { reply, .. } => {
                let _ = reply.send(Ok(Vec::new()));
            }
            Command::Partner { remote, reply } => {
                let partner = (remote == w1aw()).then(|| messagesd_client::forward::Partner {
                    config: std::sync::Arc::new(partner()),
                    queued: messages.pending_for_remote(&remote).map_or(0, |p| p.len()),
                });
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
                    queued_for(&messages, &msg_ids)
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
