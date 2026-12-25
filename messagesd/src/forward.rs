// SPDX-License-Identifier: ISC

//! The forward task, which owns the `Forwarding`.
//!
//! It runs for as long as the daemon does, and it:
//! - stores the messages that remotes forward to us (see
//!   [`messagesd_client::forward::Command::ReceiveMessage`]).
//! - runs housekeeping (message expiry, BID cleanup).
//! - answers queries from the web admin pages and BBS commands.
//!
//! Everything else uses it through [`messagesd_client::forward::Handle`], which
//! wraps the command channel.

use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use messagesd_client::Error;
use messagesd_client::forward::{
    Call, Called, Command, FORWARD_CMD_CAPACITY, Handle, HousekeepingResult, Queued, Queuing,
    Rejection, Reply,
};
use messagesd_client::fwd_history::Outcome;
use tokio::sync::{mpsc, oneshot};
use urf::station;
use urf::store::StoreError;
use urf::time::Clock;
use urf_config::{AutofwdConfig, WpConfig};
use urf_forward::fbb::sid::Offer;
use urf_mail::Delivery;
use urf_mail::message;
use userd_client::{profile, wp};

use crate::forwarding::Forwarding;
use crate::housekeeping::HousekeepingConfig;
use crate::routing::{self, History};
use crate::store::{self, Stores, hadr, message as message_store};
use crate::wp::broadcast;
use crate::{Station, USERD_WITHIN};

mod learn;

#[cfg(test)]
mod tests;

const THREAD: &str = "forward";
const CALLS: usize = 16;

/// Default staleness threshold for discarding old HADR entries.
const STALE_AFTER: SignedDuration = SignedDuration::from_hours(30 * 24);

pub struct Setup {
    pub(crate) clock: Clock,
    pub(crate) forwarding: Forwarding,
    pub(crate) housekeeping: HousekeepingConfig,
    pub(crate) profiles: profile::Handle,
    pub(crate) wp: wp::Handle,
    pub(crate) stores: Stores,
    pub(crate) autofwd: AutofwdConfig,
    pub(crate) my_id: station::Id,
    pub(crate) wp_config: Option<WpConfig>,
}

impl Setup {
    pub fn of(station: Station, stores: Stores) -> Self {
        let Station { id, mail, packet_logs, users, clock, isp_gateway: _ } = station;
        Self {
            clock,
            forwarding: mail
                .as_ref()
                .map_or_else(|| Forwarding::new(Vec::new(), id), |mail| Forwarding::of(mail, id)),
            housekeeping: mail
                .as_ref()
                .map(|mail| HousekeepingConfig::of(mail, packet_logs))
                .unwrap_or_default(),
            profiles: users.profiles,
            wp: users.wp,
            stores,
            autofwd: mail.as_ref().map(|mail| mail.autofwd.clone()).unwrap_or_default(),
            my_id: id,
            wp_config: mail.and_then(|mail| mail.wp),
        }
    }
}

pub fn start(setup: Setup) -> std::io::Result<Handle> {
    let (commands, received) = mpsc::channel(FORWARD_CMD_CAPACITY);
    let task = ForwardTask::new(setup);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    std::thread::Builder::new()
        .name(THREAD.to_owned())
        .spawn(move || runtime.block_on(task.run(received)))?;
    Ok(Handle::new(commands))
}

#[cfg(any(test, feature = "test-util"))]
pub fn spawn(setup: Setup) -> Handle {
    let (commands, received) = mpsc::channel(FORWARD_CMD_CAPACITY);
    tokio::spawn(ForwardTask::new(setup).run(received));
    Handle::new(commands)
}

struct ForwardTask {
    clock: Clock,
    forwarding: Forwarding,
    hk_config: HousekeepingConfig,
    messages: message_store::Handle,
    profiles: profile::Handle,
    wp: wp::Handle,
    wp_config: Option<WpConfig>,
    hadr: hadr::Handle,
    autofwd: AutofwdConfig,
    my_id: station::Id,
    placing: Placing,
}

enum Placing {
    Nobody,
    By(mpsc::Sender<Call>),
    Stopped,
}

struct Learned<'a> {
    hadr: &'a hadr::Handle,
    reselect: Duration,
    now: Timestamp,
}

impl History for Learned<'_> {
    fn best_partner(&self, dst: &str, among: &[station::Id]) -> Option<station::Id> {
        match self.hadr.select_partner(dst, self.now, self.reselect) {
            Ok(chosen) => chosen.filter(|partner| among.contains(partner)),
            Err(e) => {
                log::error!("Forward: choosing a partner for {dst} from history: {e}");
                None
            }
        }
    }
}

fn answer<T>(reply: Reply<T>, answered: Result<T, impl Into<store::Error>>) {
    let _ = reply.send(answered.map_err(|e| Error::from(e.into())));
}

impl ForwardTask {
    fn new(setup: Setup) -> Self {
        Self {
            clock: setup.clock,
            forwarding: setup.forwarding,
            hk_config: setup.housekeeping,
            messages: setup.stores.messages,
            profiles: setup.profiles,
            wp: setup.wp,
            wp_config: setup.wp_config,
            hadr: setup.stores.hadr,
            autofwd: setup.autofwd,
            my_id: setup.my_id,
            placing: Placing::Nobody,
        }
    }

    async fn run(mut self, mut received: mpsc::Receiver<Command>) {
        while let Some(command) = received.recv().await {
            self.process(command).await;
        }
    }

    async fn housekeep(&mut self, now: Timestamp) -> HousekeepingResult {
        let result = self.forwarding.run_housekeeping(&self.messages, &self.hk_config, now);
        if let Err(e) = self.hadr.discard_stale(now, STALE_AFTER) {
            log::error!("Housekeeping: discarding stale forwarding history: {e}");
        }
        self.broadcast_white_pages(now).await;
        result
    }

    async fn broadcast_white_pages(&mut self, now: Timestamp) {
        let Some(wp_config) = &self.wp_config else {
            return;
        };
        if wp_config.broadcast_to.is_empty() {
            return;
        }
        let said = match broadcast::composed(&self.wp, broadcast::BROADCAST_AGE, now).await {
            Ok(Some(said)) => said,
            Ok(None) => return,
            Err(e) => {
                log::error!("Housekeeping: composing the White Pages broadcast: {e}");
                return;
            }
        };
        let bulletins = wp_config
            .broadcast_to
            .iter()
            .map(|to| broadcast::broadcast_message(&self.my_id, to, &said.body, now))
            .collect();
        let created = match self.messages.create_messages(bulletins) {
            Ok(created) => created,
            Err(e) => {
                log::error!("Housekeeping: storing the White Pages broadcast: {e}");
                return;
            }
        };
        for (to, id) in wp_config.broadcast_to.iter().zip(created) {
            log::info!("Housekeeping: White Pages broadcast to {to} is message {id}");
            self.route_or_leave(id).await;
        }
        if let Err(e) = self.wp.clear_changed(&said.records).await {
            log::error!("Housekeeping: clearing the White Pages changed flags: {e}");
        }
    }

    fn partner(&self, remote: station::Id) -> station::Id {
        self.forwarding.partner_id(&remote).copied().unwrap_or(remote)
    }

    async fn process(&mut self, cmd: Command) {
        match cmd {
            Command::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(self.receive(&delivery).await);
            }
            Command::Dispositions { proposals, reply } => {
                let _ = reply.send(Ok(self.forwarding.dispositions(&proposals, &self.messages)));
            }
            Command::RoutePending { reply } => {
                let _ = reply.send(self.route_pending().await.map_err(Error::from));
            }
            Command::Reroute { reply } => {
                let _ = reply.send(self.reroute().await.map_err(Error::from));
            }
            Command::RunHousekeeping { reply } => {
                let _ = reply.send(Ok(self.housekeep(self.clock.now()).await));
            }
            Command::Partners { reply } => answer(reply, self.forwarding.partners(&self.messages)),
            Command::PlaceCalls { reply } => {
                let _ = reply.send(Ok(self.placed_by()));
            }
            Command::StopForwarding { reply } => {
                self.placing = Placing::Stopped;
                let _ = reply.send(Ok(()));
            }
            Command::ConfirmSent { msg_id, remote, reply } => {
                let remote = self.partner(remote);
                answer(reply, self.messages.confirm_sent(msg_id, &remote, self.clock.now()));
            }
            Command::Partner { remote, reply } => {
                let remote = self.partner(remote);
                answer(reply, self.forwarding.partner(&self.messages, &remote));
            }
            Command::TxQueue { remote, reply } => {
                let remote = self.partner(remote);
                answer(reply, self.forwarding.build_tx_queue(&remote, &self.messages));
            }
            Command::Reached { remote, reply } => {
                let remote = self.partner(remote);
                self.forwarding.reached(&remote, self.clock.now());
                let _ = reply.send(Ok(()));
            }
            Command::SessionEnded { remote, destinations, outcome, reply } => {
                let remote = self.partner(remote);
                answer(reply, self.session_ended(remote, &destinations, outcome));
            }
            Command::Offer { remote, reply } => {
                let remote = self.partner(remote);
                let offer =
                    self.forwarding.remote_config(&remote).map(|c| Offer::to(Some(c.as_ref())));
                let _ = reply.send(Ok(offer));
            }
            Command::ForwardNow { remote, reply } => self.forward_now(remote, reply),
            Command::RunQueue { remote, reply } => answer(reply, self.run_queue(remote)),
            Command::QueueFor { remote, msg_ids, reply } => {
                answer(reply, self.queue_for(remote, &msg_ids));
            }
        }
    }

    async fn receive(&mut self, delivery: &Delivery) -> Result<message::Id, Rejection> {
        let now = self.clock.now();
        let msg_id = self.forwarding.receive_message(delivery, &self.messages, now)?;
        if let Err(e) = self.learn(&delivery.from, &delivery.dst, &delivery.body, now).await {
            log::warn!("learning White Pages from message {msg_id}: {e}");
        }
        self.route_or_leave(msg_id).await;
        Ok(msg_id)
    }

    async fn learn(
        &self,
        from: &message::Originator,
        dst: &message::Destination,
        body: &[u8],
        now: Timestamp,
    ) -> Result<(), userd_client::Error> {
        let (message::Originator::Station(from), message::Destination::Station { to, .. }) =
            (from, dst)
        else {
            return Ok(());
        };
        learn::update_wp_from_message(&self.wp, from, body, self.forwarding.horizon(), now).await?;
        if self.wp_config.is_some() && to.is("WP") {
            learn::take_wp_updates(&self.wp, body, now).await?;
        }
        Ok(())
    }

    fn session_ended(
        &self,
        remote: station::Id,
        destinations: &[message::At],
        outcome: Outcome,
    ) -> Result<(), StoreError> {
        let now = self.clock.now();
        for dst in destinations {
            self.hadr.record_fwd(dst, &remote, outcome, now)?;
        }
        Ok(())
    }

    fn placed_by(&mut self) -> mpsc::Receiver<Call> {
        let (placer, calls) = mpsc::channel(CALLS);
        if !matches!(self.placing, Placing::Stopped) {
            self.placing = Placing::By(placer);
        }
        calls
    }

    fn place(&self, call: Call) {
        let remote = call.remote;
        let placed = match &self.placing {
            Placing::By(placer) => {
                placer.try_send(call).map_err(mpsc::error::TrySendError::into_inner)
            }
            Placing::Nobody => Err(call),
            Placing::Stopped => {
                log::debug!("Forward[{remote}]: not called, the station is shutting down");
                let _ = call.reply.send(Ok(Called::Failed));
                return;
            }
        };
        if let Err(call) = placed {
            log::warn!("Forward[{remote}]: nothing is placing calls");
            let _ = call.reply.send(Ok(Called::Failed));
        }
    }

    /// Start an outgoing forward session to a remote now, without waiting
    /// for its timer.
    fn forward_now(&self, remote: station::Id, reply: Reply<Called>) {
        let remote = self.partner(remote);
        if self.forwarding.remote_config(&remote).is_none() {
            let _ = reply.send(Ok(Called::NotAPartner));
            return;
        }
        self.place(Call { remote, reply });
    }

    fn run_queue(&self, remote: station::Id) -> Result<(), StoreError> {
        let remote = self.partner(remote);
        if !self.forwarding.is_due(&remote, &self.messages, self.clock.now())? {
            log::debug!("Forward[{remote}]: no messages for {remote}, skipping");
            return Ok(());
        }
        let (reply, _) = oneshot::channel();
        self.place(Call { remote, reply });
        Ok(())
    }

    fn queue_for(
        &self,
        remote: station::Id,
        msg_ids: &[message::Id],
    ) -> Result<Queuing, StoreError> {
        let remote = self.partner(remote);
        if self.forwarding.remote_config(&remote).is_none() {
            return Ok(Queuing::NotAPartner);
        }
        let mut queued = Vec::new();
        for &id in msg_ids {
            queued.push(match self.messages.get_header(id)? {
                Some(header) if !header.killed => {
                    self.messages.enqueue_for_remotes(id, vec![remote], self.clock.now())?;
                    Queued::Queued(id)
                }
                _ => Queued::NotFound(id),
            });
        }
        Ok(Queuing::Queued(queued))
    }

    async fn reroute(&self) -> Result<usize, routing::Error> {
        let unsent = self.messages.unroute_unsent()?;
        self.route_pending().await?;
        Ok(unsent.len())
    }

    /// Route every message that has not been routed yet, and return how
    /// many there were.
    ///
    /// Both stationd's timer and [`Command::RoutePending`]
    /// end up here, so a message reaches its partners even if whatever
    /// stored it did not ask for it to be routed.
    async fn route_pending(&self) -> Result<usize, routing::Error> {
        let pending = self.messages.unrouted()?;
        let started = Instant::now();
        let mut unanswered = None;
        for msg_id in &pending {
            match self.route(*msg_id).await {
                Err(routing::Error::Userd(e)) => {
                    unanswered.get_or_insert(e);
                    if started.elapsed() >= USERD_WITHIN {
                        break;
                    }
                }
                Err(routing::Error::Store(e)) => {
                    log::error!("Forward: routing message {msg_id}: {e}");
                }
                Ok(()) => {}
            }
        }
        if let Some(e) = unanswered {
            return Err(e.into());
        }
        if !pending.is_empty() {
            log::debug!("Forward: routed {} message(s)", pending.len());
        }
        Ok(pending.len())
    }

    async fn route_or_leave(&self, msg_id: message::Id) {
        if let Err(e) = self.route(msg_id).await {
            log::error!("Forward: message {msg_id} is not routed yet: {e}");
        }
    }

    /// Route a newly received message to forward partners.
    async fn route(&self, msg_id: message::Id) -> Result<(), routing::Error> {
        let Some(hdr) = self.messages.get_header(msg_id)? else { return Ok(()) };
        let now = self.clock.now();
        let history = Learned { hadr: &self.hadr, reselect: self.autofwd.reselect_interval, now };
        let history: Option<&dyn History> = self.autofwd.enabled.then_some(&history);
        let queued = self
            .forwarding
            .route_new_message_with_profiles(
                &hdr,
                Some(&self.profiles),
                history,
                &self.messages,
                now,
            )
            .await?;
        for remote in queued {
            if self.forwarding.remote_config(&remote).is_some_and(|cfg| cfg.send_new) {
                self.run_queue(remote)?;
            }
        }
        Ok(())
    }
}
