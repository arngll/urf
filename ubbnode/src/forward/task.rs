// SPDX-License-Identifier: ISC

//! Forward engine task — owns the ForwardEngine and runs its timer loop.
//!
//! The forward task is a long-lived service that:
//! - Periodically ticks the forward engine timer, initiating outgoing
//!   forward sessions when remotes are ready.
//! - Receives forwarded messages from remote stations (via
//!   [`ForwardCommand::ReceiveMessage`]).
//! - Runs housekeeping (message expiry, BID cleanup).
//! - Answers queries from the web admin and BBS commands.
//!
//! All interaction goes through [`ForwardHandle`], which wraps the
//! command channel.

use jiff::Timestamp;
use tokio::sync::mpsc;
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;

use std::sync::Arc;

use crate::forward::service::Called;

use crate::forward::service::FORWARD_CMD_CAPACITY;

use crate::forward::service::ForwardCommand;

use crate::forward::service::ForwardHandle;

use crate::forward::service::Queued;

use crate::forward::service::Queuing;
use crate::mail::Delivery;
use crate::mail::ForwardEngine;
use crate::mail::HousekeepingConfig;
use crate::mail::HousekeepingResult;
use crate::mail::Rejection;
use crate::mail::fbb::sid::Offer;
use crate::mail::r_line;
use crate::store::hadr;
use crate::store::message as message_store;
use crate::store::profile;
use crate::store::wp;
use crate::store::wp::logic;
use urf::store::StoreError;
use urf::transport::Connector;
use urf::transport::Endpoint;
use urf::types::config;
use urf::types::config::AutofwdConfig;
use urf::types::config::ForwardVia;
use urf::types::message;
use urf::types::station;
use urf::types::time::Clock;

pub struct Setup {
    pub clock: Clock,
    pub engine: ForwardEngine,
    pub housekeeping: HousekeepingConfig,
    pub stores: crate::store::StoreHandles,
    pub autofwd: AutofwdConfig,
    pub maint_interval: Option<Duration>,
    pub connector: Arc<dyn Connector>,
    pub my_id: station::Id,
    pub wp_enabled: bool,
    pub wp_broadcast_to: Vec<config::WpAddress>,
    pub rng: rand::rngs::StdRng,
}

/// Spawn the forward engine task.  Returns a handle for sending commands.
///
/// The task owns the `ForwardEngine`, runs a 60-second timer tick
/// internally, and processes commands from the handle.  Forward
/// sessions are spawned as sub-tasks when remotes become ready.
/// Housekeeping (message expiry, BID cleanup) runs periodically at
/// `maint_interval` (`None` disables periodic housekeeping; it can
/// still be triggered via [`ForwardCommand::RunHousekeeping`]).
pub fn spawn_forward_task(setup: Setup, cancel: CancellationToken) -> ForwardHandle {
    let Setup {
        clock,
        engine,
        housekeeping: hk_config,
        stores,
        autofwd,
        maint_interval,
        connector,
        my_id,
        wp_enabled,
        wp_broadcast_to,
        rng,
    } = setup;
    let crate::store::StoreHandles { messages, profiles, wp, hadr, mheard: _ } = stores;
    let (tx, rx) = mpsc::channel(FORWARD_CMD_CAPACITY);
    let handle = ForwardHandle::new(tx);
    let task = ForwardTask {
        clock,
        engine,
        hk_config,
        messages,
        profiles,
        wp,
        wp_enabled,
        hadr,
        autofwd,
        connector,
        my_id,
        handle: handle.clone(),
        wp_broadcast_to,
        sessions: std::collections::HashMap::new(),
        rng,
    };
    tokio::spawn(task.run(maint_interval, rx, cancel));
    handle
}

struct ForwardTask {
    clock: Clock,
    engine: ForwardEngine,
    hk_config: HousekeepingConfig,
    messages: message_store::Handle,
    profiles: profile::Handle,
    wp: wp::Handle,
    wp_enabled: bool,
    hadr: hadr::Handle,
    autofwd: AutofwdConfig,
    connector: Arc<dyn Connector>,
    my_id: station::Id,
    handle: ForwardHandle,
    wp_broadcast_to: Vec<config::WpAddress>,
    sessions: std::collections::HashMap<station::Id, tokio::task::JoinHandle<()>>,
    rng: rand::rngs::StdRng,
}

struct Learned<'a> {
    hadr: &'a hadr::Handle,
    reselect: Duration,
    now: Timestamp,
}

impl crate::mail::routing::History for Learned<'_> {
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

impl ForwardTask {
    /// The forward task main loop.
    async fn run(
        mut self,
        maint_interval: Option<Duration>,
        mut rx: mpsc::Receiver<ForwardCommand>,
        cancel: CancellationToken,
    ) {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.tick().await; // consume initial immediate tick

        // Housekeeping timer: periodic maintenance, disabled when `None`.
        let mut maint_tick = maint_interval.map(tokio::time::interval);
        if let Some(ref mut iv) = maint_tick {
            iv.tick().await; // consume initial immediate tick
        }

        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                Some(cmd) = rx.recv() => {
                    self.process(cmd);
                }
                _ = async { maint_tick.as_mut().unwrap().tick().await },
                    if maint_tick.is_some() => {
                    let result = self.housekeep(self.clock.now());
                    if result.expired > 0
                        || result.purged > 0
                        || result.bids_removed > 0
                    {
                        log::info!("Housekeeping: {result}");
                    }
                }
                _ = tick.tick() => {
                    self.route_pending();
                    if self.engine.remote_count() > 0 {
                        for remote in self.engine.timer_tick(Duration::from_secs(60), self.clock.now()) {
                            self.spawn_session(&remote, false);
                        }
                    }
                }
            }
        }
        log::info!("Forward task shutting down");
    }

    fn housekeep(&mut self, now: Timestamp) -> HousekeepingResult {
        let result = self.engine.run_housekeeping(&self.messages, &self.hk_config, now);
        if let Err(e) = self.hadr.discard_stale(now, hadr::STALE_AFTER) {
            log::error!("Housekeeping: discarding stale forwarding history: {e}");
        }
        self.broadcast_white_pages(now);
        result
    }

    fn broadcast_white_pages(&mut self, now: Timestamp) {
        if !self.wp_enabled || self.wp_broadcast_to.is_empty() {
            return;
        }
        let body = match self.wp.create_wp_broadcast(logic::BROADCAST_AGE, now) {
            Ok(Some(body)) => body,
            Ok(None) => return,
            Err(e) => {
                log::error!("Housekeeping: composing the White Pages broadcast: {e}");
                return;
            }
        };
        let mut created = Vec::new();
        for to in &self.wp_broadcast_to {
            let (header, text) = logic::broadcast_message(&self.my_id, to, &body, now);
            match self.messages.create_message(header, &text) {
                Ok(id) => {
                    log::info!("Housekeeping: White Pages broadcast to {to} is message {id}");
                    created.push(id);
                }
                Err(e) => log::error!("Housekeeping: White Pages broadcast to {to}: {e}"),
            }
        }
        for id in created {
            self.route(id);
        }
        if let Err(e) = self.wp.clear_changed() {
            log::error!("Housekeeping: clearing the White Pages changed flags: {e}");
        }
    }

    fn partner(&self, remote: station::Id) -> station::Id {
        self.engine.partner_id(&remote).cloned().unwrap_or(remote)
    }

    /// Process a single forward command.
    fn process(&mut self, cmd: ForwardCommand) {
        match cmd {
            ForwardCommand::ReceiveMessage { delivery, reply } => {
                let _ = reply.send(self.receive(delivery));
            }
            ForwardCommand::Dispositions { proposals, reply } => {
                let _ = reply.send(self.engine.dispositions(&proposals, &self.messages));
            }
            ForwardCommand::RoutePending { reply } => {
                let _ = reply.send(self.route_pending());
            }
            ForwardCommand::ConfirmSent { msg_id, remote } => {
                let remote = self.partner(remote);
                if let Err(e) = self.messages.confirm_sent(msg_id, &remote, self.clock.now()) {
                    log::error!("confirm_sent({msg_id}, {remote}): {e}");
                }
            }
            ForwardCommand::RunHousekeeping { reply } => {
                let _ = reply.send(self.housekeep(self.clock.now()));
            }
            ForwardCommand::Partners { reply } => {
                let _ = reply.send(self.engine.partners(&self.messages));
            }
            ForwardCommand::Partner { remote, reply } => {
                let remote = self.partner(remote);
                let _ = reply.send(self.engine.partner(&self.messages, &remote));
            }
            ForwardCommand::TxQueue { remote, reply } => {
                let remote = self.partner(remote);
                let queue = self.engine.build_tx_queue(&remote, &self.messages);
                let _ = reply.send(queue);
            }
            ForwardCommand::Reached { remote } => {
                let remote = self.partner(remote);
                self.engine.reached(&remote, self.clock.now());
            }
            ForwardCommand::SessionEnded { remote, destinations, outcome, reply } => {
                let remote = self.partner(remote);
                self.session_ended(remote, destinations, outcome, reply);
            }
            ForwardCommand::Offer { remote, reply } => {
                let remote = self.partner(remote);
                let _ = reply
                    .send(self.engine.remote_config(&remote).map(|c| Offer::to(Some(c.as_ref()))));
            }
            ForwardCommand::ForwardNow { remote, reply } => {
                let _ = reply.send(self.forward_now(remote));
            }
            ForwardCommand::QueueFor { remote, msg_ids, reply } => {
                let _ = reply.send(self.queue_for(remote, &msg_ids));
            }
            ForwardCommand::Reroute { reply } => {
                let _ = reply.send(self.reroute());
            }
            ForwardCommand::IsPartner { remote, reply } => {
                let remote = self.partner(remote);
                let _ = reply.send(self.engine.remote_config(&remote).is_some());
            }
        }
    }

    fn receive(&mut self, delivery: Delivery) -> Result<message::Id, Rejection> {
        let (from, dst, body) =
            (delivery.from.clone(), delivery.dst.clone(), delivery.body.clone());
        let now = self.clock.now();
        let result = self.engine.receive_message(delivery, &self.messages, now);
        if let Ok(msg_id) = &result {
            self.learn(&from, &dst, &body, now);
            self.route(*msg_id);
        }
        result
    }

    fn learn(
        &self,
        from: &message::Originator,
        dst: &message::Destination,
        body: &[u8],
        now: Timestamp,
    ) {
        let (message::Originator::Station(from), message::Destination::Station { to, .. }) =
            (from, dst)
        else {
            return;
        };
        update_wp_from_message(&self.wp, from, body, self.engine.horizon(), now);
        if self.wp_enabled && to.is("WP") {
            take_wp_updates(&self.wp, body, now);
        }
    }

    fn session_ended(
        &self,
        remote: station::Id,
        destinations: Vec<message::At>,
        outcome: crate::types::fwd_history::Outcome,
        reply: tokio::sync::oneshot::Sender<()>,
    ) {
        let now = self.clock.now();
        for dst in &destinations {
            if let Err(e) = self.hadr.record_fwd(dst, &remote, outcome, now) {
                log::error!("Forward[{remote}]: recording the session for {dst}: {e}");
            }
        }
        let (connector, hadr) = (self.connector.clone(), self.hadr.clone());
        tokio::spawn(async move {
            let hops = match connector.routes().await {
                Ok(tables) => {
                    tables.destinations.into_iter().find(|d| d.station == remote).and_then(|d| {
                        match d.word {
                            urf::types::netrom::routing::Word::Inp3 { hops, .. } => Some(hops),
                            urf::types::netrom::routing::Word::Netrom { .. } => None,
                        }
                    })
                }
                Err(_) => None,
            };
            if let Some(hops) = hops {
                for dst in &destinations {
                    if let Err(e) = hadr.update_hops(dst, &remote, hops) {
                        log::error!("Forward[{remote}]: recording the hops to {dst}: {e}");
                    }
                }
            }
            let _ = reply.send(());
        });
    }

    /// Spawn an outgoing forward session for a ready remote.
    fn forward_now(&mut self, remote: station::Id) -> Called {
        let remote = self.partner(remote);
        if self.engine.remote_config(&remote).is_none() {
            return Called::NotAPartner;
        }
        if self.forwarding_to(&remote) {
            return Called::AlreadyForwarding;
        }
        if self.spawn_session(&remote, true) { Called::Started } else { Called::Failed }
    }

    fn queue_for(
        &self,
        remote: station::Id,
        msg_ids: &[message::Id],
    ) -> Result<Queuing, StoreError> {
        let remote = self.partner(remote);
        if self.engine.remote_config(&remote).is_none() {
            return Ok(Queuing::NotAPartner);
        }
        let mut queued = Vec::new();
        for &id in msg_ids {
            queued.push(match self.messages.get_header(id)? {
                Some(header) if !header.killed => {
                    self.messages.enqueue_for_remotes(
                        id,
                        vec![remote.clone()],
                        self.clock.now(),
                    )?;
                    Queued::Queued(id)
                }
                _ => Queued::NotFound(id),
            });
        }
        Ok(Queuing::Queued(queued))
    }

    fn reroute(&mut self) -> Result<usize, StoreError> {
        let unsent = self.messages.unroute_unsent()?;
        self.route_pending();
        Ok(unsent.len())
    }

    fn forwarding_to(&self, remote: &station::Id) -> bool {
        self.sessions.get(remote).is_some_and(|session| !session.is_finished())
    }

    fn spawn_session(&mut self, remote: &station::Id, forced: bool) -> bool {
        if self.forwarding_to(remote) {
            return false;
        }
        // Verify the remote is still configured, and take how it is
        // reached from the same place its callsign comes from.
        let Some(config) = self.engine.remote_config(remote).cloned() else {
            log::warn!("Forward: unknown remote {remote}");
            return false;
        };
        let mut dst = remote.clone();

        // Build the TX queue for this remote.
        let tx_queue = match self.engine.build_tx_queue(remote, &self.messages) {
            Ok(q) => q,
            Err(e) => {
                log::error!("Forward[{remote}]: store error building TX queue: {e}");
                return false;
            }
        };
        if !forced
            && tx_queue.is_empty()
            && (config.abtp.is_some() || !self.engine.reverse_due(remote, self.clock.now()))
        {
            log::debug!("Forward[{remote}]: no messages for {dst}, skipping");
            return false;
        }

        if let Some(abtp) = &config.abtp {
            let dst = abtp.id.clone().unwrap_or_else(|| remote.clone());
            log::info!("ABTP[{remote}]: initiating session to {dst} ({} messages)", tx_queue.len());
            let called = endpoint(&config.via, dst, &self.my_id);
            let caller = crate::protocol::abtp::handshake::Caller::new(
                &mut self.rng,
                &self.my_id,
                abtp.password.as_str(),
            );
            let session = tokio::spawn(super::run_abtp_session(
                self.connector.clone(),
                self.handle.clone(),
                super::abtp::Call { remote: remote.clone(), endpoint: called, caller, tx_queue },
            ));
            self.sessions.insert(remote.clone(), session);
            return true;
        }

        // Get connect script.
        if !config.connect_script.is_empty() {
            let commands = crate::mail::script::parse_script(&config.connect_script);
            let script = crate::mail::script::Script::new(commands);
            if let Some(first_call) = script.first_connect_call() {
                match station::Id::parse(first_call) {
                    Ok(id) => {
                        log::info!("Forward[{remote}]: script overrides L4 target: {dst} → {id}");
                        dst = id;
                    }
                    Err(e) => {
                        log::warn!(
                            "Forward[{remote}]: script names an invalid call '{first_call}': {e}"
                        );
                        return false;
                    }
                }
            }
        }

        log::info!(
            "Forward[{}]: initiating session to {} ({} messages)",
            remote,
            dst,
            tx_queue.len()
        );

        let called = endpoint(&config.via, dst, &self.my_id);
        let session = tokio::spawn(super::run_forward_session(
            self.connector.clone(),
            self.handle.clone(),
            remote.clone(),
            called,
            config,
            tx_queue,
            self.clock.now(),
        ));
        self.sessions.insert(remote.clone(), session);
        true
    }

    /// Route everything the engine has not yet considered.
    ///
    /// The doorbell and the timer both end here, so a message reaches its
    /// partners whether the thing that stored it thought to ring or not.
    /// Returns how many were considered.
    fn route_pending(&mut self) -> usize {
        let pending = match self.messages.unrouted() {
            Ok(ids) => ids,
            Err(e) => {
                log::error!("Forward: cannot read what is unrouted: {e}");
                return 0;
            }
        };
        for msg_id in &pending {
            self.route(*msg_id);
        }
        if !pending.is_empty() {
            log::debug!("Forward: routed {} message(s)", pending.len());
        }
        pending.len()
    }

    /// Route a newly received message to forward partners.
    fn route(&mut self, msg_id: message::Id) {
        let hdr = match self.messages.get_header(msg_id) {
            Ok(Some(hdr)) => hdr,
            Ok(None) => return,
            Err(e) => {
                log::error!("route_new_message store error: {e}");
                return;
            }
        };
        let now = self.clock.now();
        let history = Learned { hadr: &self.hadr, reselect: self.autofwd.reselect_interval, now };
        let history: Option<&dyn crate::mail::routing::History> =
            self.autofwd.enabled.then_some(&history);
        let queued = match self.engine.route_new_message_with_profiles(
            &hdr,
            Some(&self.wp),
            Some(&self.profiles),
            history,
            &self.messages,
            now,
        ) {
            Ok(queued) => queued,
            Err(e) => {
                log::error!("route_new_message: {e}");
                return;
            }
        };
        for remote in queued {
            if self.engine.remote_config(&remote).is_some_and(|cfg| cfg.send_new) {
                self.spawn_session(&remote, false);
            }
        }
    }
}

/// How the partner is reached is its own configuration: a BBS on
/// the same channel is an AX.25 link, one the network knows a route
/// to is a NET/ROM circuit (usrv-bdz).
fn endpoint(via: &ForwardVia, dst: station::Id, my_id: &station::Id) -> Endpoint {
    match via.clone() {
        ForwardVia::Netrom => Endpoint::Netrom { dst, user: my_id.clone() },
        ForwardVia::Ax25 { port, via } => {
            Endpoint::Ax25 { port: Some(port), dst, via, src: my_id.clone() }
        }
    }
}

/// Update WhitePages from a received message's sender.
fn update_wp_from_message(
    wp: &wp::Handle,
    from: &message::Sender,
    body: &[u8],
    horizon: r_line::Horizon,
    now: Timestamp,
) {
    let taken = |hop: &r_line::Hop, ahead_days| {
        horizon.dated(hop.at, now, ahead_days) == r_line::Dated::Taken
    };
    if let Some(sender) = crate::types::wp::callsign(from) {
        let (homebbs, at) = match r_line::origin(body) {
            Some(Ok(hop)) if taken(&hop, r_line::ORIGIN_AHEAD_DAYS) => {
                (Some(hop.bbs), hop.at.min(now))
            }
            _ => (None, now),
        };
        update_home_bbs(wp, &sender, crate::types::wp::Type::Guessed, homebbs, at);
    }
    for hop in r_line::read(body).iter().filter(|hop| taken(hop, r_line::HOP_AHEAD_DAYS)) {
        if let Some(bbs) = crate::types::wp::callsign(hop.callsign()) {
            let homebbs = Some(hop.bbs.clone());
            update_home_bbs(wp, &bbs, crate::types::wp::Type::Inferred, homebbs, hop.at.min(now));
        }
    }
}

fn update_home_bbs(
    wp: &wp::Handle,
    call: &station::Callsign,
    wp_type: crate::types::wp::Type,
    homebbs: Option<message::At>,
    at: Timestamp,
) {
    let info = crate::types::wp::UpdateInfo { homebbs, ..Default::default() };
    if let Err(e) = wp.update(call, wp_type, &info, at) {
        log::warn!("WP update for {call}: {e}");
    }
}

fn take_wp_updates(wp: &wp::Handle, body: &[u8], now: Timestamp) {
    let body_str = String::from_utf8_lossy(body);
    for entry in &crate::mail::wp::message::parse_wp_message(&body_str) {
        if let Err(e) = wp.update(
            &entry.callsign,
            entry.wp_type,
            &crate::types::wp::UpdateInfo {
                name: (!entry.name.is_empty()).then(|| entry.name.clone()),
                homebbs: entry.homebbs.clone(),
                qth: (!entry.qth.is_empty()).then(|| entry.qth.clone()),
                zip: (!entry.zip.is_empty()).then(|| entry.zip.clone()),
            },
            entry.timestamp.unwrap_or(now),
        ) {
            log::warn!("WP update for {}: {e}", entry.callsign);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;
    use urf::test_util::test_config;
    use urf::types::message;

    #[tokio::test]
    async fn a_partners_hops_are_learned_from_the_route_table_when_a_session_ends() {
        use urf::types::netrom::routing::Destination;
        use urf::types::netrom::routing::Quality;
        use urf::types::netrom::routing::Tables;
        use urf::types::netrom::routing::Word;

        let crate::store::Stores { profiles, wp, hadr, mheard, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let w1aw = station::Id::parse("W1AW").unwrap();
        let tables = Tables {
            destinations: vec![Destination {
                station: w1aw.clone(),
                alias: None,
                neighbor: w1aw.clone(),
                quality: Quality::MAX,
                word: Word::Inp3 { hops: 3, rtt: Duration::from_millis(400) },
                port: "vhf0".into(),
            }],
            neighbors: Vec::new(),
        };
        let cancel = CancellationToken::new();
        let handle = spawn_forward_task(
            Setup {
                clock: Clock::fixed(Timestamp::constant(1_700_000_000, 0)),
                engine: crate::mail::ForwardEngine::new(
                    vec![],
                    station::Id::parse("N7LEM").unwrap(),
                ),
                housekeeping: HousekeepingConfig::default(),
                stores: crate::store::StoreHandles {
                    messages,
                    profiles,
                    wp,
                    hadr: hadr.clone(),
                    mheard,
                },
                autofwd: AutofwdConfig::default(),
                maint_interval: None,
                connector: Arc::new(crate::test_helpers::Double::routing(tables)),
                my_id: station::Id::parse("N7LEM").unwrap(),
                wp_enabled: false,
                wp_broadcast_to: Vec::new(),
                rng: rand::SeedableRng::seed_from_u64(0),
            },
            cancel.clone(),
        );
        handle
            .session_ended(
                &w1aw,
                vec![message::At::new("VK2DOT").unwrap()],
                crate::types::fwd_history::Outcome::Delivered {
                    rtt: Duration::from_millis(500),
                    bytes: 10,
                },
            )
            .await
            .unwrap();

        let hops = hadr
            .destinations()
            .unwrap()
            .into_iter()
            .find(|d| d.dst == "VK2DOT")
            .and_then(|d| d.partners.into_iter().find(|p| p.id == w1aw))
            .map(|p| p.hops);
        assert_eq!(hops, Some(3), "the hops to W1AW, as INP3 measured them");
        cancel.cancel();
    }
    /// Spawn a forward task for tests.
    fn spawn_test_fwd(
        engine: crate::mail::ForwardEngine,
        hk_config: crate::mail::HousekeepingConfig,
        messages: crate::store::message::Handle,
        profiles: crate::store::profile::Handle,
        wp: crate::store::wp::Handle,
        hadr: crate::store::hadr::Handle,
        cancel: CancellationToken,
    ) -> crate::forward::service::ForwardHandle {
        let (ts, _cancel) = crate::test_helpers::spawn_station();
        let connector = ts.connector.clone();
        let my_id = ts.my_id.clone();
        spawn_forward_task(
            Setup {
                clock: Clock::fixed(Timestamp::constant(1_700_000_000, 0)),
                engine,
                housekeeping: hk_config,
                stores: crate::store::StoreHandles {
                    messages,
                    profiles,
                    wp,
                    hadr,
                    mheard: crate::test_helpers::make_mheard(),
                },
                autofwd: AutofwdConfig::default(),
                maint_interval: None,
                connector,
                my_id,
                wp_enabled: false,
                wp_broadcast_to: Vec::new(),
                rng: rand::SeedableRng::seed_from_u64(0),
            },
            cancel,
        )
    }

    #[tokio::test]
    async fn a_partner_is_offered_what_its_block_allows() {
        use crate::mail::fbb::sid;
        use urf::types::config::ForwardRemoteConfig;
        use urf::types::station;

        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(
            vec![ForwardRemoteConfig {
                allow_b2: true,
                ..ForwardRemoteConfig::new(station::Id::parse("W1AW").unwrap())
            }],
            station::Id::parse("N7LEM").unwrap(),
        );
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages,
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        let w1aw = station::Id::parse("W1AW").unwrap();
        let k1abc = station::Id::parse("K1ABC").unwrap();
        assert_eq!(
            forward.offer(&w1aw).await.unwrap().map(|offer| offer.sid),
            sid::parse_sid("[noded-0.1.0-FHB2$]")
        );
        assert_eq!(forward.offer(&k1abc).await.unwrap(), None);

        cancel.cancel();
    }

    #[tokio::test]
    async fn a_partner_calling_from_its_base_callsign_is_known_as_its_block() {
        use urf::types::config::ForwardRemoteConfig;
        use urf::types::station;

        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let w1aw_bbs = station::Id::parse("W1AW-1").unwrap();
        let header = urf::test_util::new_message(
            message::Type::Personal,
            "N7LEM",
            "W1AW",
            "Queued",
            Timestamp::UNIX_EPOCH,
        );
        let queued = messages.create_message(header, "body").unwrap();
        messages
            .enqueue_for_remotes(queued, vec![w1aw_bbs.clone()], Timestamp::UNIX_EPOCH)
            .unwrap();
        let engine = crate::mail::ForwardEngine::new(
            vec![ForwardRemoteConfig::new(w1aw_bbs)],
            station::Id::parse("N7LEM").unwrap(),
        );
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages,
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        let caller = station::Id::parse("W1AW").unwrap();
        assert!(forward.offer(&caller).await.unwrap().is_some());
        assert!(forward.is_partner(&caller).await.unwrap());
        let queue = forward.tx_queue(&caller).await.unwrap();
        assert_eq!(queue.iter().map(|entry| entry.msg_id).collect::<Vec<_>>(), [queued]);
        assert!(forward.offer(&station::Id::parse("K1ABC").unwrap()).await.unwrap().is_none());

        cancel.cancel();
    }

    type Calls = tokio::sync::mpsc::Receiver<(Endpoint, urf::circuit::Circuit)>;

    fn answered_task_for(
        partner: urf::types::config::ForwardRemoteConfig,
    ) -> (ForwardHandle, Calls, CancellationToken) {
        let crate::store::Stores { profiles, wp, hadr, mheard, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine =
            crate::mail::ForwardEngine::new(vec![partner], station::Id::parse("N7LEM").unwrap());
        let (calls_tx, calls) = tokio::sync::mpsc::channel(4);
        let cancel = CancellationToken::new();
        let forward = spawn_forward_task(
            Setup {
                clock: Clock::fixed(Timestamp::constant(1_700_000_000, 0)),
                engine,
                housekeeping: HousekeepingConfig::default(),
                stores: crate::store::StoreHandles { messages, profiles, wp, hadr, mheard },
                autofwd: AutofwdConfig::default(),
                maint_interval: None,
                connector: Arc::new(crate::test_helpers::Double::answering(calls_tx)),
                my_id: station::Id::parse("N7LEM").unwrap(),
                wp_enabled: false,
                wp_broadcast_to: Vec::new(),
                rng: rand::SeedableRng::seed_from_u64(0),
            },
            cancel.clone(),
        );
        (forward, calls, cancel)
    }

    async fn calls_on_the_first_tick(reverse_flag: bool) -> Option<Endpoint> {
        use urf::types::config::ForwardRemoteConfig;

        let (_forward, mut calls, cancel) = answered_task_for(ForwardRemoteConfig {
            fwd_interval: Some(Duration::from_secs(60)),
            reverse_flag,
            ..ForwardRemoteConfig::new(station::Id::parse("W1AW").unwrap())
        });
        let call = tokio::time::timeout(Duration::from_secs(90), calls.recv()).await;
        cancel.cancel();
        call.ok().flatten().map(|(endpoint, _far)| endpoint)
    }

    #[tokio::test]
    async fn a_partner_is_called_at_once_when_the_sysop_says_so_and_only_once() {
        use urf::types::config::ForwardRemoteConfig;

        let w1aw = station::Id::parse("W1AW").unwrap();
        let (forward, mut calls, cancel) = answered_task_for(ForwardRemoteConfig {
            fwd_interval: None,
            ..ForwardRemoteConfig::new(w1aw.clone())
        });

        assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::Started);
        let (endpoint, _far) =
            tokio::time::timeout(Duration::from_secs(10), calls.recv()).await.unwrap().unwrap();
        assert_eq!(
            endpoint,
            Endpoint::Netrom { dst: w1aw.clone(), user: station::Id::parse("N7LEM").unwrap() }
        );
        assert_eq!(forward.forward_now(&w1aw).await.unwrap(), Called::AlreadyForwarding);
        assert_eq!(
            forward.forward_now(&station::Id::parse("K1ABC").unwrap()).await.unwrap(),
            Called::NotAPartner
        );
        cancel.cancel();
    }

    #[tokio::test]
    async fn the_sysop_queues_messages_for_a_partner_by_hand() {
        use urf::types::config::ForwardRemoteConfig;

        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let w1aw = station::Id::parse("W1AW").unwrap();
        let engine = crate::mail::ForwardEngine::new(
            vec![ForwardRemoteConfig {
                fwd_interval: None,
                ..ForwardRemoteConfig::new(w1aw.clone())
            }],
            station::Id::parse("N7LEM").unwrap(),
        );
        let local = messages
            .create_message(
                urf::test_util::new_message(
                    message::Type::Personal,
                    "N7LEM",
                    "VK2DOT",
                    "Nobody routes this",
                    Timestamp::constant(1_700_000_000, 0),
                ),
                "hello",
            )
            .unwrap();
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages.clone(),
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        assert_eq!(
            forward.queue_for(&w1aw, vec![local, message::Id(9)]).await.unwrap(),
            Queuing::Queued(vec![Queued::Queued(local), Queued::NotFound(message::Id(9))])
        );
        assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), vec![local]);
        assert_eq!(
            forward.queue_for(&station::Id::parse("K1ABC").unwrap(), vec![local]).await.unwrap(),
            Queuing::NotAPartner
        );
        cancel.cancel();
    }

    #[tokio::test]
    async fn a_reroute_sends_what_waited_for_an_old_route_by_the_routes_as_they_are() {
        use urf::types::config::ForwardRemoteConfig;

        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let w1aw = station::Id::parse("W1AW").unwrap();
        let old = station::Id::parse("N0OLD").unwrap();
        let engine = crate::mail::ForwardEngine::new(
            vec![ForwardRemoteConfig {
                fwd_interval: None,
                to_calls: vec!["VK2DOT".into()],
                ..ForwardRemoteConfig::new(w1aw.clone())
            }],
            station::Id::parse("N7LEM").unwrap(),
        );
        let waiting = messages
            .create_message(
                urf::test_util::new_message(
                    message::Type::Personal,
                    "N7LEM",
                    "VK2DOT",
                    "Routed before W1AW took VK2DOT",
                    Timestamp::constant(1_700_000_000, 0),
                ),
                "hello",
            )
            .unwrap();
        messages
            .enqueue_and_mark_routed(
                waiting,
                vec![old.clone()],
                Timestamp::constant(1_700_000_000, 0),
            )
            .unwrap();
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages.clone(),
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        assert_eq!(forward.reroute().await.unwrap(), 1);
        assert_eq!(messages.pending_for_remote(&w1aw).unwrap(), vec![waiting]);
        assert_eq!(messages.pending_for_remote(&old).unwrap(), vec![]);
        cancel.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn a_reverse_partner_is_called_with_nothing_to_send() {
        assert_eq!(
            calls_on_the_first_tick(true).await,
            Some(Endpoint::Netrom {
                dst: urf::types::station::Id::parse("W1AW").unwrap(),
                user: urf::types::station::Id::parse("N7LEM").unwrap(),
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_with_nothing_to_send_and_no_reverse_flag_is_not_called() {
        assert_eq!(calls_on_the_first_tick(false).await, None);
    }

    fn delivery(
        msg_type: message::Type,
        to: &str,
        at_bbs: &str,
        bid: &str,
        subject: &str,
        body: &[u8],
    ) -> crate::mail::Delivery {
        crate::mail::Delivery {
            msg_type,
            from: "VK2DOT".into(),
            dst: urf::test_util::station(to, at_bbs),
            bid: urf::types::message::Bid::new(bid),
            subject: subject.into(),
            body: bytes::Bytes::copy_from_slice(body),
            attachments: Vec::new(),
        }
    }

    #[tokio::test]
    async fn fwd_receive_message_via_forward_handle() {
        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(vec![], station::Id::parse("N7LEM").unwrap());
        let cancel = CancellationToken::new();
        let fwd_handle = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages.clone(),
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        let result = fwd_handle
            .receive_message(delivery(
                message::Type::Personal,
                "N7LEM",
                "NOAM",
                "BID999",
                "Test",
                b"Hello from forward",
            ))
            .await;
        let header = messages.get_header(result.unwrap()).unwrap().unwrap();
        assert_eq!(header.created, Timestamp::from_second(1_700_000_000).unwrap());

        cancel.cancel();
    }

    #[tokio::test]
    async fn a_sender_is_seen_while_the_white_pages_are_not_broadcast() {
        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(vec![], station::Id::parse("N7LEM").unwrap());
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages,
            profiles,
            wp.clone(),
            hadr,
            cancel.clone(),
        );

        forward
            .receive_message(delivery(
                message::Type::Personal,
                "N7LEM",
                "NOAM",
                "BID1",
                "Test",
                b"Hello",
            ))
            .await
            .unwrap();
        let seen = wp
            .lookup(&station::Callsign::new("VK2DOT").unwrap())
            .unwrap()
            .map(|record| (record.seen_count, record.last_seen));
        assert_eq!(seen, Some((1, Some(Timestamp::constant(1_700_000_000, 0)))));

        cancel.cancel();
    }

    #[tokio::test]
    async fn a_white_pages_update_is_not_taken_while_the_white_pages_are_not_broadcast() {
        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(vec![], station::Id::parse("N7LEM").unwrap());
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages,
            profiles,
            wp.clone(),
            hadr,
            cancel.clone(),
        );

        forward
            .receive_message(delivery(
                message::Type::Bulletin,
                "WP",
                "WW",
                "BID2",
                "WP Update",
                b"On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n",
            ))
            .await
            .unwrap();
        assert_eq!(wp.lookup(&station::Callsign::new("N7LEM").unwrap()).unwrap(), None);

        cancel.cancel();
    }

    fn forwarding_to_ab8pa() -> (ForwardHandle, message_store::Handle, wp::Handle, CancellationToken)
    {
        use urf::types::config::AtCall;
        use urf::types::config::ForwardRemoteConfig;

        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(
            vec![ForwardRemoteConfig {
                at_calls: vec![AtCall::Named(message::At::new("AB8PA").unwrap())],
                ..ForwardRemoteConfig::new(station::Id::parse("AB8PA-1").unwrap())
            }],
            station::Id::parse("AB8PB").unwrap(),
        );
        let cancel = CancellationToken::new();
        let forward = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages.clone(),
            profiles,
            wp.clone(),
            hadr,
            cancel.clone(),
        );
        (forward, messages, wp, cancel)
    }

    async fn a_reply_is_queued_for_ab8pa(
        forward: &ForwardHandle,
        messages: &message_store::Handle,
        to: &str,
    ) {
        let reply = messages
            .create_message(
                urf::test_util::new_message(
                    message::Type::Personal,
                    "KD8QQQ",
                    to,
                    "Re: Playground test two",
                    Timestamp::constant(1_700_000_000, 0),
                ),
                "Thanks, got it.",
            )
            .unwrap();
        forward.route_pending().await.unwrap();
        let partner = station::Id::parse("AB8PA-1").unwrap();
        assert_eq!(messages.pending_for_remote(&partner).unwrap(), vec![reply]);
    }

    #[tokio::test]
    async fn a_home_bbs_the_white_pages_know_routes_while_they_are_not_broadcast() {
        let (forward, messages, wp, cancel) = forwarding_to_ab8pa();
        wp.update(
            &station::Callsign::new("KD8XYZ").unwrap(),
            crate::types::wp::Type::Guessed,
            &crate::types::wp::UpdateInfo {
                homebbs: message::At::new("AB8PA"),
                ..Default::default()
            },
            Timestamp::constant(1_699_000_000, 0),
        )
        .unwrap();

        a_reply_is_queued_for_ab8pa(&forward, &messages, "KD8XYZ").await;

        cancel.cancel();
    }

    #[tokio::test]
    async fn the_white_pages_learn_nothing_from_r_lines_dated_too_long_ago() {
        let (forward, _messages, wp, cancel) = forwarding_to_ab8pa();
        forward
            .receive_message(delivery(
                message::Type::Personal,
                "KD8QQQ",
                "AB8PB",
                "1_AB8PA",
                "Old news",
                b"R:230816/2213Z 1@AB8PA.MI.USA.NA noded0.1.0\r\n\r\nHello\n",
            ))
            .await
            .unwrap();

        let home = |call: &str| {
            wp.lookup(&station::Callsign::new(call).unwrap())
                .unwrap()
                .map(|record| (record.first_homebbs, record.second_homebbs))
        };
        assert_eq!(home("VK2DOT"), Some((None, None)), "seen, and nothing more");
        assert_eq!(home("AB8PA"), None);

        cancel.cancel();
    }

    #[tokio::test]
    async fn a_reply_goes_to_the_bbs_the_r_lines_say_the_sender_is_at() {
        let (forward, messages, wp, cancel) = forwarding_to_ab8pa();
        let body = format!(
            "R:231114/2200Z 1@AB8PA.MI.USA.NA noded{}\r\n\r\nHello\n",
            env!("CARGO_PKG_VERSION")
        );
        forward
            .receive_message(delivery(
                message::Type::Personal,
                "KD8QQQ",
                "AB8PB",
                "1_AB8PA",
                "Playground test two",
                body.as_bytes(),
            ))
            .await
            .unwrap();

        let heard = Some(Timestamp::constant(1_699_999_200, 0));
        let record = |call: &str| {
            wp.lookup(&station::Callsign::new(call).unwrap()).unwrap().map(|record| {
                (record.wp_type, record.first_homebbs, record.second_homebbs, record.last_modified)
            })
        };
        let at = message::At::new("AB8PA.MI.USA.NA");
        assert_eq!(
            record("VK2DOT"),
            Some((crate::types::wp::Type::Guessed, at.clone(), at.clone(), heard))
        );
        assert_eq!(
            record("AB8PA"),
            Some((crate::types::wp::Type::Inferred, at.clone(), at, heard))
        );
        a_reply_is_queued_for_ab8pa(&forward, &messages, "VK2DOT").await;

        cancel.cancel();
    }

    #[tokio::test]
    async fn fwd_confirm_sent_via_forward_handle() {
        use urf::types::config::ForwardRemoteConfig;
        use urf::types::station;

        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(
            vec![ForwardRemoteConfig {
                fwd_interval: Some(Duration::from_secs(60)),
                ..ForwardRemoteConfig::new(station::Id::parse("W1AW").unwrap())
            }],
            station::Id::parse("N7LEM").unwrap(),
        );
        let cancel = CancellationToken::new();
        let fwd_handle = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages.clone(),
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        // Create a message and enqueue it for W1AW.
        let hdr = message::New {
            msg_type: message::Type::Bulletin,
            from: "N7LEM".into(),
            dst: urf::test_util::station("WX", "WW"),
            subject: "Test".into(),
            created: Timestamp::UNIX_EPOCH,
            ..Default::default()
        };
        let msg_id = messages.create_message(hdr, "test").unwrap();
        let w1aw = station::Id::parse("W1AW").unwrap();
        messages.enqueue_for_remotes(msg_id, vec![w1aw.clone()], Timestamp::UNIX_EPOCH).unwrap();
        assert!(!messages.pending_for_remote(&w1aw).unwrap().is_empty());

        fwd_handle.confirm_sent(msg_id, w1aw.clone()).await.unwrap();
        // Send a round-trip query to ensure the fire-and-forget has been processed.
        let _ = fwd_handle.partners().await;

        assert!(messages.pending_for_remote(&w1aw).unwrap().is_empty());
        cancel.cancel();
    }

    #[tokio::test]
    async fn fwd_receive_duplicate_bid_rejected() {
        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(vec![], station::Id::parse("N7LEM").unwrap());
        let cancel = CancellationToken::new();
        let fwd_handle = spawn_test_fwd(
            engine,
            HousekeepingConfig::default(),
            messages,
            profiles,
            wp,
            hadr,
            cancel.clone(),
        );

        let result1 = fwd_handle
            .receive_message(delivery(
                message::Type::Bulletin,
                "WX",
                "WW",
                "DUPBID",
                "Weather",
                b"data",
            ))
            .await;
        assert!(result1.is_ok());

        let result2 = fwd_handle
            .receive_message(delivery(
                message::Type::Bulletin,
                "WX",
                "WW",
                "DUPBID",
                "Weather2",
                b"data2",
            ))
            .await;
        assert_eq!(result2.unwrap_err().to_string(), "forward: duplicate BID: DUPBID");

        cancel.cancel();
    }

    #[tokio::test]
    async fn forward_handle_run_housekeeping() {
        let crate::store::Stores { profiles, wp, hadr, mheard: _, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        let engine = crate::mail::ForwardEngine::new(vec![], station::Id::parse("N7LEM").unwrap());
        let hk_config = crate::mail::HousekeepingConfig::default();
        let cancel = CancellationToken::new();
        let handle =
            spawn_test_fwd(engine, hk_config, messages, profiles, wp, hadr, cancel.clone());

        let result = handle.run_housekeeping().await.unwrap();
        assert_eq!(
            result,
            crate::mail::HousekeepingResult::default(),
            "nothing to expire in an empty store"
        );

        cancel.cancel();
    }

    async fn housekeeping_with_white_pages(
        wp_enabled: bool,
    ) -> (ForwardHandle, message_store::Handle, CancellationToken) {
        let crate::store::Stores { profiles, wp, hadr, mheard, messages } =
            crate::store::open_stores(&test_config()).expect("open test stores");
        wp.update(
            &station::Callsign::new("VK2DOT").unwrap(),
            crate::types::wp::Type::User,
            &crate::types::wp::UpdateInfo {
                name: Some("Dan".into()),
                homebbs: message::At::new("W1AW"),
                qth: Some("Seattle".into()),
                zip: Some("98101".into()),
            },
            Timestamp::constant(1_700_000_000, 0),
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let handle = spawn_forward_task(
            Setup {
                clock: Clock::fixed(Timestamp::constant(1_700_000_000, 0)),
                engine: crate::mail::ForwardEngine::new(
                    vec![],
                    station::Id::parse("N7LEM").unwrap(),
                ),
                housekeeping: HousekeepingConfig::default(),
                stores: crate::store::StoreHandles {
                    messages: messages.clone(),
                    profiles,
                    wp: wp.clone(),
                    hadr,
                    mheard,
                },
                autofwd: AutofwdConfig::default(),
                maint_interval: None,
                connector: Arc::new(urf::transport::Unattached),
                my_id: station::Id::parse("N7LEM").unwrap(),
                wp_enabled,
                wp_broadcast_to: vec!["WP@W1AW".parse().unwrap(), "WP@VK2DOT".parse().unwrap()],
                rng: rand::SeedableRng::seed_from_u64(0),
            },
            cancel.clone(),
        );

        handle.run_housekeeping().await.unwrap();
        (handle, messages, cancel)
    }

    #[tokio::test]
    async fn housekeeping_sends_the_white_pages_to_each_configured_address() {
        let (handle, messages, cancel) = housekeeping_with_white_pages(true).await;

        let headers = messages.all_headers().unwrap();
        let sent: Vec<_> = headers
            .iter()
            .map(|h| (h.msg_type, h.from.clone(), h.dst.clone(), h.subject.as_str()))
            .collect();
        assert_eq!(
            sent,
            [
                (
                    message::Type::Personal,
                    "SYSTEM".into(),
                    urf::test_util::station("SYSOP", ""),
                    "Housekeeping"
                ),
                (
                    message::Type::Bulletin,
                    "N7LEM".into(),
                    urf::test_util::station("WP", "W1AW"),
                    "WP Update"
                ),
                (
                    message::Type::Bulletin,
                    "N7LEM".into(),
                    urf::test_util::station("WP", "VK2DOT"),
                    "WP Update"
                ),
            ],
            "the report to the sysop, then one bulletin per address"
        );
        let date = urf::types::time::utc(Timestamp::constant(1_700_000_000, 0), "%y%m%d");
        assert_eq!(
            messages.read_body(headers[1].id).unwrap(),
            format!("On {date} VK2DOT/U @ W1AW zip 98101 Dan Seattle\r\n")
        );
        handle.run_housekeeping().await.unwrap();
        let broadcasts =
            messages.all_headers().unwrap().iter().filter(|h| h.subject == "WP Update").count();
        assert_eq!(broadcasts, 2, "nothing changed since, so nothing more is sent");
        cancel.cancel();
    }

    #[tokio::test]
    async fn housekeeping_sends_no_white_pages_while_the_station_does_not_take_part() {
        let (_handle, messages, cancel) = housekeeping_with_white_pages(false).await;
        let subjects: Vec<String> =
            messages.all_headers().unwrap().into_iter().map(|h| h.subject).collect();
        assert_eq!(subjects, ["Housekeeping"]);
        cancel.cancel();
    }
}
