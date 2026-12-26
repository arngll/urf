// SPDX-License-Identifier: ISC

//! The forward task, which owns the `Forwarding`.
//!
//! It runs for as long as the daemon does, and it:
//! - stores the messages that remotes forward to us (see
//!   [`Command::ReceiveMessage`]).
//! - runs housekeeping (message expiry, BID cleanup).
//! - answers queries from the web admin pages and BBS commands.
//!
//! Everything else uses it through [`Handle`], which
//! wraps the command channel.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::{Call, Called, HousekeepingResult, Queuing};
use messagesd_client::fwd_history::Outcome;
use tokio::sync::{mpsc, oneshot};
use urf::station;
use urf::time::Clock;
use urf_config::{AutofwdConfig, WpConfig};
use urf_forward::fbb::sid::Offer;
use urf_mail::Delivery;
use urf_mail::message;
use urf_store::StoreError;
use userd_client::sessions::Sessions;
use userd_client::{profile, wp};

use crate::delivery::Rejection;
use crate::forwarding::Forwarding;
use crate::housekeeping::HousekeepingConfig;
use crate::routing::{self, History};
use crate::store::{self, Stores, hadr, message as message_store};
use crate::wp::broadcast;
use crate::{Station, USERD_WITHIN};

mod handle;
mod learn;
mod notice;

use handle::{Command, PartnerRequest, Reply};
pub(crate) use handle::{Error, Handle};
use notice::Notice;

#[cfg(test)]
mod tests;

const THREAD: &str = "forward";
const CALLS: usize = 16;

/// Default staleness threshold for discarding old HADR entries.
const STALE_AFTER: SignedDuration = SignedDuration::from_hours(30 * 24);

pub(crate) struct Setup {
    pub(crate) clock: Clock,
    pub(crate) forwarding: Forwarding,
    pub(crate) housekeeping: HousekeepingConfig,
    pub(crate) profiles: profile::Handle,
    pub(crate) wp: wp::Handle,
    pub(crate) sessions: Sessions,
    pub(crate) stores: Stores,
    pub(crate) autofwd: AutofwdConfig,
    pub(crate) my_id: station::Id,
    pub(crate) wp_config: Option<WpConfig>,
    pub(crate) isp_gateway: bool,
}

impl Setup {
    pub(crate) fn of(station: Station, stores: Stores) -> Self {
        let Station { id, mail, users, sessions, clock, isp_gateway } = station;
        Self {
            clock,
            forwarding: mail
                .as_ref()
                .map_or_else(|| Forwarding::new(Vec::new(), id), |mail| Forwarding::of(mail, id)),
            housekeeping: mail.as_ref().map(HousekeepingConfig::of).unwrap_or_default(),
            profiles: users.profiles,
            wp: users.wp,
            sessions,
            stores,
            autofwd: mail.as_ref().map(|mail| mail.autofwd.clone()).unwrap_or_default(),
            my_id: id,
            wp_config: mail.and_then(|mail| mail.wp),
            isp_gateway,
        }
    }
}

pub(crate) fn start(setup: Setup) -> std::io::Result<Handle> {
    let (handle, received) = Handle::channel();
    let task = ForwardTask::new(setup);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    std::thread::Builder::new()
        .name(THREAD.to_owned())
        .spawn(move || runtime.block_on(task.run(received)))?;
    Ok(handle)
}

#[cfg(any(test, feature = "test-util"))]
pub(crate) fn spawn(setup: Setup) -> Handle {
    let (handle, received) = Handle::channel();
    tokio::spawn(ForwardTask::new(setup).run(received));
    handle
}

struct ForwardTask {
    clock: Clock,
    forwarding: Forwarding,
    hk_config: HousekeepingConfig,
    messages: message_store::Handle,
    profiles: profile::Handle,
    wp: wp::Handle,
    sessions: Sessions,
    wp_config: Option<WpConfig>,
    hadr: hadr::Handle,
    autofwd: AutofwdConfig,
    my_id: station::Id,
    isp_gateway: bool,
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
    let _ = reply.send(answered.map_err(Into::into));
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
            sessions: setup.sessions,
            wp_config: setup.wp_config,
            hadr: setup.stores.hadr,
            autofwd: setup.autofwd,
            my_id: setup.my_id,
            isp_gateway: setup.isp_gateway,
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

    async fn process(&mut self, cmd: Command) {
        match cmd {
            Command::Submit { delivery, reply } => {
                let _ = reply.send(self.submit(&delivery).await);
            }
            Command::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(self.receive(&delivery).await);
            }
            Command::ReceiveFromInternet { delivery, reply } => {
                let _ = reply.send(self.receive_from_internet(&delivery).await);
            }
            Command::Released { msg_id, reply } => answer(reply, self.released(msg_id).await),
            Command::Dispositions { proposals, reply } => {
                let _ = reply.send(self.forwarding.dispositions(&proposals, &self.messages));
            }
            Command::RoutePending { reply } => {
                let _ = reply.send(self.route_pending().await);
            }
            Command::Reroute { reply } => {
                let _ = reply.send(self.reroute().await);
            }
            Command::RunHousekeeping { reply } => {
                let _ = reply.send(self.housekeep(self.clock.now()).await);
            }
            Command::Partners { reply } => answer(reply, self.forwarding.partners(&self.messages)),
            Command::PlaceCalls { reply } => {
                let _ = reply.send(self.placed_by());
            }
            Command::StopForwarding { reply } => {
                self.placing = Placing::Stopped;
                let _ = reply.send(());
            }
            Command::Partner { remote, request } => {
                let partner = self.forwarding.partner_id(&remote).copied().unwrap_or(remote);
                self.process_for(partner, request);
            }
        }
    }

    fn process_for(&mut self, partner: station::Id, request: PartnerRequest) {
        match request {
            PartnerRequest::ConfirmSent { msg_id, reply } => {
                answer(reply, self.messages.confirm_sent(msg_id, &partner, self.clock.now()));
            }
            PartnerRequest::Status { reply } => {
                answer(reply, self.forwarding.partner(&self.messages, &partner));
            }
            PartnerRequest::TxQueue { reply } => {
                answer(reply, self.forwarding.build_tx_queue(&partner, &self.messages));
            }
            PartnerRequest::Reached { reply } => {
                self.forwarding.reached(&partner, self.clock.now());
                let _ = reply.send(());
            }
            PartnerRequest::SessionEnded { msg_ids, outcome, reply } => {
                answer(reply, self.session_ended(partner, &msg_ids, outcome));
            }
            PartnerRequest::Offer { reply } => {
                let config = self.forwarding.remote_config(&partner);
                let _ = reply.send(config.map(|c| Offer::to(Some(c.as_ref()))));
            }
            PartnerRequest::ForwardNow { reply } => self.forward_now(partner, reply),
            PartnerRequest::RunQueue { reply } => answer(reply, self.run_queue(partner)),
            PartnerRequest::QueueFor { msg_ids, reply } => {
                answer(reply, self.queue_for(partner, &msg_ids));
            }
        }
    }

    async fn submit(&self, delivery: &Delivery) -> Result<Accepted, Rejection> {
        if !self.isp_gateway && matches!(delivery.dst, message::Destination::Email(_)) {
            return Err(Rejection::NoGateway);
        }
        let accepted = self.forwarding.submit(delivery, &self.messages, self.clock.now())?;
        let msg_id = accepted.id();
        self.mark_sent(msg_id, &delivery.from);
        self.route_or_leave(msg_id).await;
        Ok(accepted)
    }

    fn mark_sent(&self, msg_id: message::Id, from: &message::Originator) {
        let message::Originator::Station(sender) = from else { return };
        let Ok(sender) = station::Callsign::new(sender) else { return };
        if let Err(e) = self.messages.mark_sent(msg_id, &sender) {
            log::warn!("Forward: marking message {msg_id} seen by {sender}, who sent it: {e}");
        }
    }

    async fn receive(&mut self, delivery: &Delivery) -> Result<message::Id, Rejection> {
        let now = self.clock.now();
        let accepted = self.forwarding.receive_message(delivery, &self.messages, now)?;
        let msg_id = accepted.id();
        if let Accepted::Stored(_) = accepted {
            self.learn(msg_id, &delivery.from, &delivery.dst, &delivery.body, now).await;
        }
        self.route_or_leave(msg_id).await;
        Ok(msg_id)
    }

    async fn receive_from_internet(
        &mut self,
        delivery: &Delivery,
    ) -> Result<message::Id, Rejection> {
        let now = self.clock.now();
        let msg_id = self.forwarding.receive_from_internet(delivery, &self.messages, now)?;
        self.route_or_leave(msg_id).await;
        Ok(msg_id)
    }

    async fn released(&self, msg_id: message::Id) -> Result<(), store::Error> {
        let Some(header) = self.messages.get_header(msg_id)? else { return Ok(()) };
        let body = self.messages.read_body(msg_id)?;
        self.learn(msg_id, &header.from, &header.dst, &body, header.created).await;
        Ok(())
    }

    async fn learn(
        &self,
        msg_id: message::Id,
        from: &message::Originator,
        dst: &message::Destination,
        body: &[u8],
        arrived: Timestamp,
    ) {
        if let Err(e) = self.learn_white_pages(from, dst, body, arrived).await {
            log::warn!("learning White Pages from message {msg_id}: {e}");
        }
    }

    async fn learn_white_pages(
        &self,
        from: &message::Originator,
        dst: &message::Destination,
        body: &[u8],
        arrived: Timestamp,
    ) -> Result<(), userd_client::Error> {
        let (message::Originator::Station(from), message::Destination::Station { to, .. }) =
            (from, dst)
        else {
            return Ok(());
        };
        let horizon = self.forwarding.horizon();
        learn::update_wp_from_message(&self.wp, from, body, horizon, arrived).await?;
        if self.wp_config.is_some() && to.is("WP") {
            learn::take_wp_updates(&self.wp, body, arrived).await?;
        }
        Ok(())
    }

    fn session_ended(
        &self,
        remote: station::Id,
        msg_ids: &[message::Id],
        outcome: Outcome,
    ) -> Result<(), StoreError> {
        let now = self.clock.now();
        for dst in self.forwarding.destinations(msg_ids, &self.messages)? {
            self.hadr.record_fwd(&dst, &remote, outcome, now)?;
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
            Placing::By(placer) => placer.try_send(call).is_ok(),
            Placing::Nobody => false,
            Placing::Stopped => {
                log::debug!("Forward[{remote}]: not called, the station is shutting down");
                return;
            }
        };
        if !placed {
            log::warn!("Forward[{remote}]: nothing is placing calls");
        }
    }

    /// Start an outgoing forward session to a remote now, without waiting
    /// for its timer.
    fn forward_now(&self, remote: station::Id, reply: oneshot::Sender<Called>) {
        if self.forwarding.remote_config(&remote).is_none() {
            let _ = reply.send(Called::NotAPartner);
            return;
        }
        self.place(Call { remote, reply });
    }

    fn run_queue(&self, remote: station::Id) -> Result<(), StoreError> {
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
        if self.forwarding.remote_config(&remote).is_none() {
            return Ok(Queuing::NotAPartner);
        }
        let now = self.clock.now();
        let queued = msg_ids.iter().map(|&id| self.messages.queue_for_partner(id, &remote, now));
        Ok(Queuing::Queued(queued.collect::<Result<_, _>>()?))
    }

    async fn reroute(&self) -> Result<usize, routing::Error> {
        let unsent: HashSet<message::Id> = self.messages.unroute_unsent()?.into_iter().collect();
        self.route_unrouted(&unsent).await?;
        Ok(unsent.len())
    }

    /// Route every message that has not been routed yet, and return how
    /// many there were.
    ///
    /// Both stationd's timer and [`Command::RoutePending`]
    /// end up here, so a message reaches its partners even if whatever
    /// stored it did not ask for it to be routed.
    async fn route_pending(&self) -> Result<usize, routing::Error> {
        self.route_unrouted(&HashSet::new()).await
    }

    async fn route_unrouted(
        &self,
        routed_before: &HashSet<message::Id>,
    ) -> Result<usize, routing::Error> {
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
                Ok(Some(local)) if !routed_before.contains(msg_id) => self.tell_addressee(&local),
                Ok(_) => {}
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
        match self.route(msg_id).await {
            Ok(Some(local)) => self.tell_addressee(&local),
            Ok(None) => {}
            Err(e) => log::error!("Forward: message {msg_id} is not routed yet: {e}"),
        }
    }

    fn tell_addressee(&self, local: &message::Header) {
        let Some(Notice { user, text }) = Notice::of(local, &self.my_id) else { return };
        let id = local.id;
        let sessions = self.sessions.clone();
        tokio::spawn(async move {
            if let Err(e) = sessions.tell_user(&user, &text).await {
                log::info!("Forward: {user} is not told of message {id}: {e}");
            }
        });
    }

    /// Route a newly received message to forward partners.
    async fn route(&self, msg_id: message::Id) -> Result<Option<message::Header>, routing::Error> {
        let Some(hdr) = self.messages.get_header(msg_id)? else { return Ok(None) };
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
        if queued.is_empty() {
            return Ok(Some(hdr));
        }
        for remote in queued {
            if self.forwarding.remote_config(&remote).is_some_and(|cfg| cfg.send_new) {
                self.run_queue(remote)?;
            }
        }
        Ok(None)
    }
}
