//! Per-link thread state.
//!
//! Each AX.25 data-link connection runs in its own OS thread.
//! The thread receives frames from the switch dispatcher and
//! drives the link state machine, timer store, and transmit path.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use tracing::{debug, info, trace, warn};

use bytes::Bytes;
use protocol::ax25::compress::{CompressSession, DecompressResult};
use protocol::ax25::link::{Event, Link};
use protocol::ax25::segment::{ReassembleResult, SegmentSession};
use protocol::ax25::state::{
    Disconnected, Effects, ErrorCode, Fatal, Indication, LinkContext, TimerControl, TimerId, Timers,
};
use protocol::ax25::{Addressed, Modulus, Pid};

use crate::session;
use crate::switch::{self, LinkKey, LinkParams};

/// Whether the session can take a message now.
enum Room {
    Slot(tokio::sync::mpsc::OwnedPermit<session::Received>),
    None,
    Gone,
}

/// How soon a frame a full tap refused is offered again.
const TAP_RETRY: Duration = Duration::from_millis(20);

/// How often to check for channel disconnect when no timers are pending.
const SHUTDOWN_CHECK: Duration = Duration::from_secs(1);

/// Per-link thread state.
/// Which owner of a link, besides its text session: the NET/ROM
/// router, or ROSE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Netrom,
    Rose,
}

pub(crate) struct LinkThread {
    /// Link key: (remote, local) station IDs.
    key: LinkKey,
    /// Port identifier for transmit routing through the switch.
    port_id: crate::port::Id,
    /// Port name cached at construction to avoid Arc lookup on every log.
    port_name: String,
    /// AX.25 link state machine.
    link: Link,
    /// Link context (params, RTT estimator, version override).
    ctx: LinkContext,
    /// Receive frames from the switch/port dispatcher.
    frame_rx: crossbeam_channel::Receiver<Addressed>,
    /// Shared switch handle for transmitting and management.
    switch: switch::Handle,
    /// Timer store: (deadline, seq) -> TimerId.
    /// Single-link, so no LinkKey needed in the value.
    timers: BTreeMap<(Instant, u64), TimerId>,
    /// Monotonic counter for timer insertion order.
    timer_seq: u64,
    /// When the link was last in use: data delivered to the session,
    /// or data the session wrote taken into the transmit window.  The
    /// kill timer reaps a link idle in both directions for
    /// `kill_timeout`.
    last_data: Option<Instant>,
    /// Kill timer duration (0 = disabled).
    kill_timeout: Duration,
    /// DCD state: true when carrier is detected on the channel.
    dcd_active: bool,
    /// When DCD became active (for computing pause duration).
    dcd_since: Option<Instant>,
    /// The session using this link, once one is attached.
    session: Option<session::Attachment>,
    /// The router's end of this link, for NET/ROM: made with the
    /// first NET/ROM frame tapped off the link, or given when the
    /// router placed the link.  Its writes go down the link like the
    /// session's; what it hears is that the link is up or gone, since
    /// frames reach it by the tap.
    netrom: Option<session::Attachment>,
    /// ROSE's end of this link, for a link to a ROSE neighbour.
    rose: Option<session::Attachment>,
    /// What the session wrote, compressed and segmented as the link
    /// agreed, waiting for the transmit window: the window takes one
    /// piece at a time and refuses the rest until the peer
    /// acknowledges.  The session was told we have it.
    held: VecDeque<(Pid, Bytes)>,
    /// Reassembly of PID 0x08 segments from the peer, and the
    /// segmenting of what the session writes.
    segments: SegmentSession,
    /// Compression, when both sides agreed to it at XID.
    compression: CompressSession,
    /// Where NET/ROM and ROSE frames go; text goes to the session.
    taps: switch::Taps,
    /// Where a session, or the router, arrives for a link that already
    /// exists: a call to a station this link reaches.
    attach_rx: crossbeam_channel::Receiver<switch::Served>,
    control_rx: crossbeam_channel::Receiver<switch::Control>,
    /// Text put together from segments or decompressed while the
    /// session had no room for it.  The drain stops here until it
    /// does.
    pending_text: Option<(Pid, Bytes)>,
    /// A NET/ROM or ROSE frame its tap had no room for, with the
    /// tap's name.  The drain stops here until it goes, and what is
    /// behind it fills the receive window as text does.
    pending_tap: Option<(&'static str, switch::Tapped)>,
    /// The session has been told the link is up.  A link that comes
    /// up again under it is one that started over, and the session is
    /// told that instead.
    session_connected: bool,
    /// A reset the session had no room to hear.  Delivered after
    /// what the old link took for the session, before what the new
    /// link takes.
    pending_reset: Option<session::Reset>,
    /// The digipeaters this link's frames go through, in the order
    /// they visit them.  Empty for a link with nobody in between.
    path: Vec<protocol::station::Id>,
    /// Whether a text service is what admitted this link, and so
    /// whether it is offered one when the link comes up.  A
    /// neighbour's link was admitted by the network layer and is
    /// nobody's until its first frame says whose.
    admitted_by_a_text_service: bool,
    /// The piece the state machine handed back, because the transmit
    /// window is full or the peer is busy.  `offer_held` puts it at
    /// the front of `held` and stops offering.
    refused: Option<(Pid, Bytes)>,
    /// Set when the session asked the link down and the peer has not
    /// yet taken everything the session wrote.  DISC waits for it:
    /// see `owed_to_the_peer`.
    disconnect_when_sent: bool,
}

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Construct a new link thread for a single AX.25 connection.
    ///
    /// The `key` is (remote, local) — `LinkContext` takes (local, remote).
    pub(crate) fn new(
        key: LinkKey,
        port_id: crate::port::Id,
        port_name: String,
        inbox: switch::Inbox,
        link_params: LinkParams,
        switch: switch::Handle,
        origin: &switch::Origin,
    ) -> Self {
        let ctx = link_params.context(&key);

        Self {
            key,
            port_id,
            port_name,
            link: Link::Disconnected(Disconnected),
            ctx,
            frame_rx: inbox.frames,
            control_rx: inbox.control,
            attach_rx: inbox.attach,
            taps: switch.taps(),
            switch,
            timers: BTreeMap::new(),
            timer_seq: 0,
            last_data: None,
            kill_timeout: link_params.kill_timeout,
            dcd_active: false,
            dcd_since: None,
            session: None,
            netrom: None,
            rose: None,
            held: VecDeque::new(),
            segments: SegmentSession::new(),
            compression: CompressSession::disabled(),
            refused: None,
            disconnect_when_sent: false,
            pending_text: None,
            pending_tap: None,
            session_connected: false,
            pending_reset: None,
            path: origin.path(),
            admitted_by_a_text_service: origin.admitted_by_a_text_service(),
        }
    }

    /// Address a frame through the digipeaters this link goes by.
    ///
    /// The path is where the link's frames go: what the caller named,
    /// or, for a link a peer opened, the way its request came, the
    /// other way about.
    fn address_through_path(&self, frame: &mut protocol::ax25::Frame) {
        if !self.path.is_empty() && frame.digipeaters().is_empty() {
            frame.through(&self.path);
        }
    }

    /// Whether the link is up: the peer has answered and the windows
    /// are in force.  A link still calling, or waiting for the answer
    /// to its DISC, is not up, and nothing may be written into it.
    fn is_up(&self) -> bool {
        matches!(self.link, Link::Connected(_) | Link::TimerRecovery(_))
    }

    /// Give this link a session to serve.
    ///
    /// If the link is already up, the session is told so at once: it
    /// must never have to infer the connection from the first byte.
    /// A link still coming up tells the session when it does.
    pub(crate) fn attach(&mut self, session: session::Attachment) {
        let up = self.is_up();
        self.session = Some(session);
        if up {
            self.tell_connected();
        }
        self.drain_to_session();
    }

    /// Someone to serve on a link that already exists: a session or
    /// the router's end, each of which the link has one of.  A second
    /// is told the link is busy.
    pub(crate) fn serve(&mut self, served: switch::Served) {
        match served {
            switch::Served::Nobody => {}
            switch::Served::Offer => {
                // A text service registered after the link came up.
                // A link it would have been offered at connect is
                // offered now, so a caller waiting to be greeted is
                // not stranded by the order the two arrived in.
                if self.session.is_none()
                    && self.admitted_by_a_text_service
                    && self.is_up()
                    && self.offer_connection(false)
                {
                    self.tell_connected();
                    self.drain_to_session();
                }
            }
            switch::Served::Session(session) => {
                if self.session.is_some() {
                    session.send_closed(session::Closed::AlreadyLinked);
                } else if self.has_owner() {
                    session.send_closed(session::Closed::InternodeLink);
                } else {
                    self.attach(session);
                }
            }
            switch::Served::Router(router) => {
                if self.netrom.is_none() {
                    self.attach_netrom(router);
                } else {
                    router.send_closed(session::Closed::AlreadyLinked);
                }
            }
            switch::Served::Rose(rose) => {
                if self.rose.is_none() {
                    self.attach_rose(rose);
                } else {
                    rose.send_closed(session::Closed::AlreadyLinked);
                }
            }
        }
    }

    /// Give this link ROSE's end, for a link placed to a ROSE
    /// neighbour.  Told the link is up as a session would be.
    pub(crate) fn attach_rose(&mut self, rose: session::Attachment) {
        let up = self.is_up();
        self.rose = Some(rose);
        if up {
            self.tell_owners_connected();
        }
    }

    /// Give this link the router's end, for a link placed to a
    /// neighbour node.  Told the link is up as a session would be.
    pub(crate) fn attach_netrom(&mut self, router: session::Attachment) {
        let up = self.is_up();
        self.netrom = Some(router);
        if up {
            self.tell_owners_connected();
        }
    }

    /// Call the station at the far end.
    ///
    /// Only for a link we are placing: an inbound link answers the
    /// SABM already waiting in its frame queue.
    pub(crate) fn call(&mut self) {
        debug!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            "calling"
        );
        self.handle_event(Event::ConnectRequest);
    }

    /// How much the session has handed us that the transmit window has
    /// not taken yet.
    #[cfg(test)]
    pub(crate) fn held_for_transmit(&self) -> usize {
        self.held.len()
    }

    /// The port this link is associated with.
    #[cfg(test)]
    pub(crate) fn port_name(&self) -> &str {
        &self.port_name
    }

    /// The (remote, local) key identifying this link.
    #[cfg(test)]
    pub(crate) fn key(&self) -> &LinkKey {
        &self.key
    }
}

// ---------------------------------------------------------------------------
// Event loop
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Main event loop — blocks until the frame channel disconnects.
    ///
    /// On exit, notifies the switch via [`switch::Handle::link_down`].
    pub(crate) fn run(&mut self) {
        loop {
            // Poll DCD state from the port's Mac.
            let dcd_now = self
                .switch
                .mac(self.port_id)
                .map(|m| m.dcd())
                .unwrap_or(false);
            if dcd_now != self.dcd_active {
                self.on_dcd_change(dcd_now);
            }

            let mut timeout = self.nearest_timeout().min(SHUTDOWN_CHECK);
            if self.pending_tap.is_some() {
                timeout = timeout.min(TAP_RETRY);
            }
            // A link with no session has nothing to hear from one, so
            // that arm simply never fires.  Nor does it while the link
            // holds a frame the window refused: the next request stays
            // in the session's channel until the peer acknowledges.
            // Nor after the session's goodbye, which was the last
            // thing it had to say.
            let frame_rx = self.frame_rx.clone();
            let session_rx = match &self.session {
                Some(attached) if self.held.is_empty() && !self.disconnect_when_sent => {
                    attached.requests().clone()
                }
                _ => crossbeam_channel::never(),
            };
            let router_rx = match &self.netrom {
                Some(router) if self.held.is_empty() => router.requests().clone(),
                _ => crossbeam_channel::never(),
            };
            let rose_rx = match &self.rose {
                Some(rose) if self.held.is_empty() => rose.requests().clone(),
                _ => crossbeam_channel::never(),
            };
            let attach_rx = self.attach_rx.clone();
            let control_rx = self.control_rx.clone();
            crossbeam_channel::select! {
                recv(control_rx) -> result => {
                    match result {
                        Ok(switch::Control::Disconnect) => {
                            info!(
                                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                                "modem came back; disconnecting its links"
                            );
                            self.handle_event(Event::DisconnectRequest);
                        }
                        Ok(switch::Control::Polled) => self.handle_event(Event::Polled),
                        Err(_) => {}
                    }
                }
                recv(attach_rx) -> result => {
                    if let Ok(served) = result {
                        self.serve(served);
                    }
                }
                recv(frame_rx) -> result => {
                    match result {
                        Ok(frame) => self.handle_frame(frame),
                        Err(_) => {
                            // Channel disconnected — graceful shutdown.
                            self.graceful_shutdown();
                            break;
                        }
                    }
                }
                recv(session_rx) -> result => {
                    match result {
                        Ok(request) => self.handle_request(request),
                        Err(_) => {
                            // The session let go of the link.  Take it
                            // down rather than leave the peer talking
                            // to nobody.
                            self.session = None;
                            self.graceful_shutdown();
                            break;
                        }
                    }
                }
                recv(router_rx) -> result => {
                    match result {
                        Ok(request) => self.handle_request(request),
                        Err(_) => {
                            if self.owner_gone(Owner::Netrom) {
                                break;
                            }
                        }
                    }
                }
                recv(rose_rx) -> result => {
                    match result {
                        Ok(request) => self.handle_request(request),
                        Err(_) => {
                            if self.owner_gone(Owner::Rose) {
                                break;
                            }
                        }
                    }
                }
                default(timeout) => {
                    self.fire_expired_timers();
                    self.reap_if_idle();
                }
            }

            // Anything at all may have made room: an ack that opened
            // the transmit window, or a session that read.
            self.drain_to_session();
            self.offer_held();
            self.disconnect_if_sent();

            if self.finished() {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "link finished"
                );
                break;
            }
        }
    }

    /// Whether this link has nothing left to do.
    ///
    /// A link thread serves one connection.  Once that connection is
    /// down and the session that was using it has gone, the thread has
    /// no reason to exist -- and every reason not to: while it lives,
    /// its entry stays in the switch's link table, and the next caller
    /// from the same station is routed into it instead of being
    /// offered to a listener.  That caller would connect to nobody.
    fn finished(&self) -> bool {
        self.session.is_none() && matches!(self.link, Link::Disconnected(_))
    }

    /// Process one event (non-blocking).  Returns `false` if the
    /// frame channel is disconnected.  Intended for tests.
    #[cfg(test)]
    fn process_one(&mut self) -> bool {
        match self.frame_rx.try_recv() {
            Ok(frame) => {
                self.handle_frame(frame);
                self.drain_to_session();
                self.offer_held();
                self.disconnect_if_sent();
                true
            }
            Err(crossbeam_channel::TryRecvError::Empty) => true,
            Err(crossbeam_channel::TryRecvError::Disconnected) => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Frame and event dispatch
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Wrap a received frame in an Event and dispatch it.
    /// Read a frame under this link's modulus and give it to the
    /// state machine.
    ///
    /// The switch parses only the addresses, because the width of an
    /// I- or S-frame's control field is this link's negotiated
    /// modulus, which only this thread knows.  What does not read as
    /// a frame under it is logged and dropped: there is nothing else
    /// it could be.
    fn handle_frame(&mut self, frame: Addressed) {
        match frame.into_frame(self.ctx.modulus()) {
            Ok(frame) => {
                trace!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    control = ?frame.control(), "frame in"
                );
                // A DAMA master polls the station, not the link: every
                // link on the port has its turn (ukza-aqi.23).
                let polled = frame.from_dama_master() && frame.is_poll();
                self.handle_event(Event::FrameReceived(frame));
                if polled {
                    self.switch.polled(self.port_id, &self.key);
                }
            }
            Err(e) => debug!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                error = %e, "frame this link cannot read"
            ),
        }
    }

    /// Core dispatch: drive the link state machine with an event.
    ///
    /// Takes ownership of `self.link` (temporarily replacing with
    /// Disconnected), calls `Link::handle`, processes effects, and
    /// stores the new link state.
    fn handle_event(&mut self, event: Event) {
        let link = std::mem::replace(&mut self.link, Link::Disconnected(Disconnected));
        let was_disconnected = matches!(link, Link::Disconnected(_));

        trace!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            state = %link, event = %event, "dispatching link event"
        );

        let (new_link, effects) = link.handle(&mut self.ctx, event);

        if effects == Effects::EMPTY {
            trace!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                state = %new_link, "event had no effect"
            );
        }

        // Track transitions out of Disconnected (new connection).
        if was_disconnected && !matches!(new_link, Link::Disconnected(_)) {
            crate::metrics::record_link_created(&self.port_name);
        }

        self.link = new_link;
        self.process_effects(effects);
    }

    /// Take everything the session has asked for.
    ///
    /// Test entry point for the `session_rx` arm of [`run`].
    ///
    /// [`run`]: LinkThread::run
    #[cfg(test)]
    pub(crate) fn process_requests(&mut self) {
        let Some(rx) = self.session.as_ref().map(|a| a.requests().clone()) else {
            return;
        };
        loop {
            self.drain_to_session();
            self.offer_held();
            self.disconnect_if_sent();
            if !self.held.is_empty() || self.disconnect_when_sent {
                return;
            }
            match rx.try_recv() {
                Ok(request) => self.handle_request(request),
                Err(_) => return,
            }
        }
    }

    /// Do what the session asked.
    fn handle_request(&mut self, request: session::Request) {
        match request {
            session::Request::Data { pid, data } => {
                // Accepted here and answered for later: the session is
                // entitled to assume we keep what we take.  Compressed
                // if agreed, then cut to the I-field: segments at v2.2,
                // plain pieces at v2.0, which has no segmenter.
                let (pid, data) = if self.ctx.compression() {
                    self.compression.compress_outbound(&data)
                } else {
                    (pid, data)
                };
                let max = self.ctx.max_info_len();
                match self.ctx.modulus() {
                    Modulus::Mod128 => match self.segments.segment_outbound(pid, &data, max) {
                        Ok(pieces) => self.held.extend(pieces),
                        Err(e) => warn!(
                            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                            error = %e, len = data.len(), "a write the segmenter cannot cut is dropped"
                        ),
                    },
                    Modulus::Mod8 => self.held.extend(
                        data.chunks(usize::from(max))
                            .map(|piece| (pid, Bytes::copy_from_slice(piece))),
                    ),
                }
            }
            session::Request::Disconnect => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "session asked to disconnect"
                );
                let owed = self.owed_to_the_peer();
                if owed > 0 {
                    debug!(
                        port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                        owed, "DISC waits for what the session wrote"
                    );
                    self.disconnect_when_sent = true;
                } else {
                    self.handle_event(Event::DisconnectRequest);
                }
            }
        }
    }

    /// Pieces the session wrote that the peer has not taken: those
    /// still held for the transmit window, and those in it that the
    /// peer has not acknowledged.
    ///
    /// A DISC would discard both, so a session's disconnect waits for
    /// this to reach zero.  Nothing new is taken from the session
    /// meanwhile, and the wait is bounded by T1 and N2: a peer that
    /// never acknowledges ends the link as a timeout instead.
    fn owed_to_the_peer(&self) -> usize {
        if !self.is_up() {
            return 0;
        }
        self.held.len() + usize::from(self.link.outstanding())
    }

    /// Take the link down if that is all the session was waiting for.
    fn disconnect_if_sent(&mut self) {
        if !self.disconnect_when_sent || self.owed_to_the_peer() > 0 {
            return;
        }
        debug!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            "what the session wrote has gone; disconnecting"
        );
        self.disconnect_when_sent = false;
        self.handle_event(Event::DisconnectRequest);
    }

    /// Offer what is held to the transmit window, piece by piece.
    ///
    /// The state machine hands data back when its window is full or
    /// the peer is busy.  What comes back stays held, at the front,
    /// and is offered again when the window next opens, because the
    /// session was told we had it.
    fn offer_held(&mut self) {
        if !matches!(self.link, Link::Connected(_)) {
            return;
        }
        while let Some((pid, data)) = self.held.pop_front() {
            self.handle_event(Event::DataRequest(pid, data));
            if let Some(refused) = self.refused.take() {
                self.held.push_front(refused);
                return;
            }
            self.last_data = Some(Instant::now());
        }
    }

    /// Move what the peer sent to whoever it is for.
    ///
    /// Text goes to the session, and only while the session has room
    /// for it: what is left behind stays in the receive window, which
    /// is what fills it, sets `own_busy`, and puts RNR on the wire --
    /// the peer stops talking because the application stopped
    /// listening, which is the whole point of the flow control AX.25
    /// already has.  NET/ROM and ROSE go to their taps the same way: a
    /// tap with no room holds the frame, what is behind it fills the
    /// window, and the peer hears RNR; nothing is lost.  A PID nobody
    /// consumes is dropped and counted.
    fn drain_to_session(&mut self) {
        // A session that has gone is noticed here whatever the window
        // holds: the link comes down after it.
        if self.session.as_ref().is_some_and(session::Attachment::gone) {
            self.session_gone();
            return;
        }
        if self.netrom.as_ref().is_some_and(session::Attachment::gone)
            && self.owner_gone(Owner::Netrom)
        {
            return;
        }
        if self.rose.as_ref().is_some_and(session::Attachment::gone) && self.owner_gone(Owner::Rose)
        {
            return;
        }
        loop {
            if let Some((name, tapped)) = self.pending_tap.take()
                && !self.offer_tap(name, tapped)
            {
                return;
            }
            if let Some((pid, data)) = self.pending_text.take() {
                match self.text_room() {
                    Room::Slot(slot) => self.deliver(slot, pid, data),
                    Room::None => {
                        self.pending_text = Some((pid, data));
                        return;
                    }
                    Room::Gone => return,
                }
            }
            if let Some(why) = self.pending_reset.take() {
                match self.session.as_ref().map(session::Attachment::room) {
                    Some(Ok(Some(slot))) => {
                        slot.send(session::Received::Reset(why));
                    }
                    Some(Ok(None)) => {
                        self.pending_reset = Some(why);
                        return;
                    }
                    Some(Err(session::Gone)) => {
                        self.session_gone();
                        return;
                    }
                    // Nobody to tell.
                    None => {}
                }
            }
            let head = match self.link {
                Link::Connected(ref connected) => connected.next_rx_pid(),
                Link::TimerRecovery(ref recovering) => recovering.next_rx_pid(),
                _ => return,
            };
            let Some(head) = head else {
                return;
            };
            // Text is taken only when the session has room for it.
            // On a link the router uses, text nobody serves is taken
            // and dropped, so what follows it is not held up.
            let slot = match head {
                Pid::NetRom if self.taps.netrom.as_ref().is_some_and(|t| t.is_full()) => return,
                Pid::X25Plp if self.taps.rose.as_ref().is_some_and(|t| t.is_full()) => return,
                Pid::NoLayer3 => match self.text_room() {
                    Room::Slot(slot) => Some(slot),
                    Room::Gone if self.text_is_dropped() => None,
                    Room::None | Room::Gone => return,
                },
                _ => None,
            };
            let taken = match self.link {
                Link::Connected(ref mut connected) => connected.take_rx_data(&self.ctx),
                // Recovery is about the peer answering our poll; what
                // it sent before is delivered as the model has it
                // (SessionConsumes in TimerRecovery).
                Link::TimerRecovery(ref mut recovering) => recovering.take_rx_data(&self.ctx),
                _ => return,
            };
            let Some((pid, data, effects)) = taken else {
                return;
            };
            // The drain may have cleared the busy condition, in which
            // case these effects hold the RR that says so.
            self.process_effects(effects);
            let Some((pid, data)) = self.readable(pid, data) else {
                continue;
            };
            match pid {
                Pid::NoLayer3 => match slot {
                    Some(slot) => self.deliver(slot, pid, data),
                    // Put together from what was not text on the wire:
                    // the room is asked for now.
                    None => match self.text_room() {
                        Room::Slot(slot) => self.deliver(slot, pid, data),
                        Room::None => {
                            self.pending_text = Some((pid, data));
                            return;
                        }
                        Room::Gone if self.text_is_dropped() => {
                            crate::metrics::record_frame_dropped("no_session");
                            debug!(
                                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                                len = data.len(), "text nobody serves dropped; the router uses the link"
                            );
                        }
                        Room::Gone => return,
                    },
                },
                Pid::NetRom => self.tap_netrom(data),
                Pid::X25Plp => self.tap_rose(data),
                other => {
                    crate::metrics::record_frame_dropped("no_consumer");
                    debug!(
                        port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                        pid = ?other, len = data.len(), "no consumer for this PID"
                    );
                }
            }
        }
    }

    /// A frame off the wire as the session reads it, or `None` when
    /// there is nothing yet to read.
    ///
    /// Segments are put back together, then what was agreed compressed
    /// is decompressed; a piece of either is not delivered, and
    /// neither is one that does not fit what came before.
    fn readable(&mut self, pid: Pid, data: Bytes) -> Option<(Pid, Bytes)> {
        let (pid, data) = match self.segments.reassemble_inbound(pid, data) {
            ReassembleResult::Data(pid, data) | ReassembleResult::Reassembled(pid, data) => {
                (pid, data)
            }
            ReassembleResult::Accumulating => return None,
            ReassembleResult::Error(e) => {
                warn!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    error = %e, "a segment that does not fit its run is dropped"
                );
                return None;
            }
        };
        match self.compression.decompress_inbound(pid, data) {
            DecompressResult::Data(data) => Some((pid, data)),
            DecompressResult::Decompressed(data) => Some((Pid::NoLayer3, data)),
            DecompressResult::Accumulating => None,
            DecompressResult::Error(e) => {
                warn!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    error = %e, "compressed data that cannot be read is dropped"
                );
                self.compression.reset();
                None
            }
        }
    }

    /// Hand over what the peer sent before the link went.
    ///
    /// The window it was in is dropped with the state that held it, so
    /// the teardown hands it out and this is the last chance to pass
    /// it on (ukza-6tc.6).  There is no waiting: the teardown is in
    /// the same batch of effects as the indication that closes the
    /// session, and a session with no room for this is one that is
    /// about to be told the link is gone.
    fn deliver_last(&mut self, pid: Pid, data: Bytes) {
        let Some((pid, data)) = self.readable(pid, data) else {
            return;
        };
        match pid {
            Pid::NoLayer3 => match self.text_room() {
                Room::Slot(slot) => self.deliver(slot, pid, data),
                Room::None | Room::Gone => {
                    crate::metrics::record_frame_dropped("link_gone");
                    debug!(
                        port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                        len = data.len(),
                        "what the peer sent last is dropped: nobody is reading"
                    );
                }
            },
            Pid::NetRom => self.tap_netrom(data),
            Pid::X25Plp => self.tap_rose(data),
            other => {
                crate::metrics::record_frame_dropped("no_consumer");
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    pid = ?other, len = data.len(), "no consumer for this PID"
                );
            }
        }
    }

    /// The link is up, with the parameters XID settled on: what sits
    /// above the window starts afresh with them.
    fn link_came_up(&mut self) {
        self.segments = SegmentSession::new();
        self.compression = CompressSession::new(self.ctx.compression(), self.ctx.max_info_len());
    }

    /// Offer the connection to whoever listens for the address the
    /// peer dialled.
    ///
    /// A connection is what is offered, and what Accept takes; what
    /// the client makes of it is its own business.  So it is offered
    /// when the link comes up, not when the first text frame proves
    /// somebody wants text: a caller that waits for a banner, which
    /// is every TNC user, would otherwise wait for ever.
    ///
    /// `ends_it` says whether nobody taking it should end the link.
    /// A link exists at all because something above it was in service
    /// on the station ID dialled: a text service, which is what this
    /// offer goes to, or the network layer on this node's own
    /// callsign, which is how a neighbour's link arrives and has no
    /// text service behind it.  So the offer at connect finds nobody
    /// for a neighbour's link, or where the text service has gone or
    /// filled its backlog since the SABM was answered; in both the
    /// link stays and the first text frame asks again, and it is that
    /// ask which ends a link nothing serves.
    fn offer_connection(&mut self, ends_it: bool) -> bool {
        if !matches!(self.link, Link::Connected(_) | Link::TimerRecovery(_)) {
            return false;
        }
        let (attachment, session) = session::attach();
        let call = crate::listener::Incoming::Link {
            key: self.key,
            port: self.port_id,
            session,
        };
        match self.switch.listeners().offer(call) {
            Ok(()) => {
                info!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "connection offered"
                );
                self.session = Some(attachment);
                self.session_connected = false;
                true
            }
            Err(_) if self.has_owner() => {
                // The router, or ROSE, uses this link: it stays, and
                // the text nobody serves is dropped.
                warn!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "text arrived and nobody will take a session for it — dropped; the router uses the link"
                );
                false
            }
            Err(_) if ends_it => {
                warn!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "text arrived and nobody will take a session for it — disconnecting"
                );
                self.handle_event(Event::DisconnectRequest);
                false
            }
            // Nobody is listening for the address the peer dialled,
            // and what the link is for is not settled yet.
            Err(_) => false,
        }
    }

    /// Whether text nobody serves is dropped rather than ending the
    /// link: on a link the router uses, the link is worth more than
    /// the text.
    fn text_is_dropped(&self) -> bool {
        self.session.is_none() && self.has_owner()
    }

    /// Whether the router or ROSE uses this link.
    fn has_owner(&self) -> bool {
        self.netrom.is_some() || self.rose.is_some()
    }

    /// A slot in the session's channel, if the session has room.
    fn text_room(&mut self) -> Room {
        if self.session.is_none() {
            if !self.offer_connection(true) {
                return Room::Gone;
            }
            self.tell_connected();
        }
        let Some(attached) = &self.session else {
            return Room::Gone;
        };
        match attached.room() {
            Ok(Some(slot)) => Room::Slot(slot),
            Ok(None) => Room::None,
            Err(session::Gone) => {
                self.session_gone();
                Room::Gone
            }
        }
    }

    fn deliver(
        &mut self,
        slot: tokio::sync::mpsc::OwnedPermit<session::Received>,
        pid: Pid,
        data: Bytes,
    ) {
        trace!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            ?pid, len = data.len(), "delivering to session"
        );
        self.last_data = Some(Instant::now());
        slot.send(session::Received::Data { pid, data });
    }

    /// A NET/ROM frame to the router.  The first one off a link the
    /// router did not place brings the router its end of the link.
    fn tap_netrom(&mut self, data: Bytes) {
        if self.taps.netrom.is_none() {
            self.no_tap("netrom", data.len());
            return;
        }
        let session = if self.netrom.is_none() {
            let (router, session) = session::attach();
            self.netrom = Some(router);
            self.tell_owners_connected();
            Some(session)
        } else {
            None
        };
        self.hand_to_tap("netrom", data, session);
    }

    /// A ROSE frame to the ROSE thread.  The first one off a link ROSE
    /// did not place brings it its end of the link.
    fn tap_rose(&mut self, data: Bytes) {
        if self.taps.rose.is_none() {
            self.no_tap("rose", data.len());
            return;
        }
        let session = if self.rose.is_none() {
            let (rose, session) = session::attach();
            self.rose = Some(rose);
            self.tell_owners_connected();
            Some(session)
        } else {
            None
        };
        self.hand_to_tap("rose", data, session);
    }

    fn no_tap(&self, name: &str, len: usize) {
        crate::metrics::record_frame_dropped("no_tap");
        debug!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            tap = name, len, "no tap for this PID yet"
        );
    }

    /// Hand a frame to a tap without waiting on it.
    fn hand_to_tap(&mut self, name: &'static str, data: Bytes, session: Option<session::Session>) {
        let tapped = switch::Tapped {
            key: self.key,
            port: self.port_id,
            data,
            session,
        };
        self.offer_tap(name, tapped);
    }

    /// A frame to its tap: taken, or kept for the next try while the
    /// tap has no room.  Whether the drain may go on.
    fn offer_tap(&mut self, name: &'static str, tapped: switch::Tapped) -> bool {
        let tap = match name {
            "netrom" => self.taps.netrom.clone(),
            _ => self.taps.rose.clone(),
        };
        let Some(tap) = tap else {
            self.no_tap(name, tapped.data.len());
            return true;
        };
        match tap.try_send(tapped) {
            Ok(()) => true,
            Err(crossbeam_channel::TrySendError::Full(tapped)) => {
                self.pending_tap = Some((name, tapped));
                false
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                crate::metrics::record_frame_dropped("tap_gone");
                warn!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    tap = name, "tap gone; frame lost"
                );
                true
            }
        }
    }

    /// The router let go of the link.  With no session either, the
    /// link comes down: there is nobody left to move anything for.
    /// Returns whether it did.
    /// An owner let go of the link.  With no session and no other
    /// owner left, the link comes down; whether it did.
    fn owner_gone(&mut self, owner: Owner) -> bool {
        match owner {
            Owner::Netrom => self.netrom = None,
            Owner::Rose => self.rose = None,
        }
        if self.session.is_some() || self.has_owner() {
            return false;
        }
        info!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            ?owner, "owner gone and no session — disconnecting"
        );
        self.handle_event(Event::DisconnectRequest);
        true
    }

    /// Tell the router and ROSE the link is up, if they have room to
    /// hear it.  An owner that has gone is noticed here.
    fn tell_owners_connected(&mut self) {
        for owner in [Owner::Netrom, Owner::Rose] {
            let slot = match owner {
                Owner::Netrom => self.netrom.as_ref().map(session::Attachment::room),
                Owner::Rose => self.rose.as_ref().map(session::Attachment::room),
            };
            match slot {
                Some(Ok(Some(slot))) => {
                    slot.send(session::Received::Connected);
                }
                Some(Ok(None)) | None => {}
                Some(Err(session::Gone)) => {
                    self.owner_gone(owner);
                }
            }
        }
    }

    /// Tell the session the link is up: Connected the first time, and
    /// a reset after that, since a link that comes up under a session
    /// already on it is one the peer started over.
    ///
    /// The channel is empty when a session is first told, so Connected
    /// has its slot.
    fn tell_connected(&mut self) {
        self.tell_owners_connected();
        if self.session_connected {
            self.reset_session(session::Reset::Remote);
            return;
        }
        let slot = match &self.session {
            Some(attached) => attached.room(),
            None => return,
        };
        match slot {
            Ok(Some(slot)) => {
                slot.send(session::Received::Connected);
                self.session_connected = true;
            }
            Ok(None) => warn!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "the session has no room to be told the link is up"
            ),
            Err(session::Gone) => self.session_gone(),
        }
    }

    /// The link started over under the session: what was in flight
    /// is gone, and the session is told once it has read what the old
    /// link gave it.
    fn reset_session(&mut self, why: session::Reset) {
        if self.session.is_none() {
            return;
        }
        info!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            ?why, "link reset; the session is told"
        );
        self.pending_reset = Some(why);
        self.drain_to_session();
    }

    /// The session has gone: take the link down after it.
    fn session_gone(&mut self) {
        info!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            "session gone — disconnecting"
        );
        self.session = None;
        self.session_connected = false;
        self.pending_reset = None;
        self.disconnect_when_sent = false;
        self.handle_event(Event::DisconnectRequest);
    }

    /// Send a DisconnectRequest through the state machine so DISC
    /// is transmitted before the thread exits.
    fn graceful_shutdown(&mut self) {
        if !matches!(self.link, Link::Disconnected(_)) {
            debug!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "graceful shutdown — sending DisconnectRequest"
            );
            self.handle_event(Event::DisconnectRequest);
        }
        // The engine is taking the link with it, and the session, if
        // one is still attached, hears why.
        self.close_session(session::Closed::EngineShutdown);
    }

    /// Kill timer: disconnect if no user data for `kill_timeout`.
    fn reap_if_idle(&mut self) {
        self.reap_if_idle_at(Instant::now());
    }

    /// The kill timer with explicit `now` for testability.
    fn reap_if_idle_at(&mut self, now: Instant) {
        if self.kill_timeout.is_zero() {
            return;
        }
        if matches!(self.link, Link::Disconnected(_)) {
            return;
        }
        let stale = match self.last_data {
            Some(ts) => now.duration_since(ts) >= self.kill_timeout,
            None => false,
        };
        if stale {
            info!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "kill timer: disconnecting idle link"
            );
            self.handle_event(Event::DisconnectRequest);
        }
    }
}

// ---------------------------------------------------------------------------
// Effects processing
// ---------------------------------------------------------------------------

impl LinkThread {
    fn process_effects(&mut self, effects: Effects) {
        for mut frame in effects.transmit {
            trace!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                control = ?frame.control(), "frame out"
            );
            self.address_through_path(&mut frame);
            crate::metrics::record_frame_transmitted(&self.port_name);
            self.switch
                .transmit_on_port(self.port_id, frame.encode().into());
        }
        // Nothing to transmit is not nothing to send: a link under a
        // DAMA master keeps what it would send until it is polled.
        if self.link.holding() {
            trace!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "holding for a turn"
            );
        }

        match effects.timers {
            Timers::One(tc) => self.apply_timer(tc),
            Timers::Two(tc1, tc2) => {
                self.apply_timer(tc1);
                self.apply_timer(tc2);
            }
            Timers::None => {}
        }

        for indication in effects.indications {
            let is_teardown = indication.is_terminal();
            self.handle_indication(indication);

            if is_teardown {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "link teardown — clearing timers"
                );
                self.timers.clear();
                self.last_data = None;
            }
        }
    }

    fn handle_indication(&mut self, ind: Indication) {
        if matches!(
            ind,
            Indication::Connect { .. }
                | Indication::ConnectConfirm
                | Indication::Error { code: ErrorCode::F }
        ) {
            self.link_came_up();
        }
        let remote = &self.key.0;
        let local = &self.key.1;
        match ind {
            Indication::Connect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link connected");
                self.last_data = Some(Instant::now());
                // The peer opened this, and a text service is what let
                // it: offer the connection now, so that whoever serves
                // the address it dialled can greet the caller without
                // waiting to be spoken to first.  A neighbour's link
                // was admitted by the network layer and waits for its
                // first frame to say whose it is.
                if self.session.is_none() && self.admitted_by_a_text_service {
                    self.offer_connection(false);
                }
                self.tell_connected();
                self.drain_to_session();
            }
            Indication::ConnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "connection confirmed");
                self.last_data = Some(Instant::now());
                self.tell_connected();
            }
            Indication::Disconnect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link disconnected");
                self.close_session(session::Closed::Normal);
            }
            Indication::ConnectRefused => {
                info!(
                    port = %self.port_name, %remote, %local,
                    "peer asked for v2.2, which this link does not speak — refused"
                );
                self.close_session(session::Closed::LinkFailure);
            }
            Indication::DisconnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "disconnect confirmed");
                self.close_session(session::Closed::Normal);
            }
            Indication::Data { pid, data } => {
                self.deliver_last(pid, data);
            }
            Indication::UnitData { ref data } => {
                info!(
                    port = %self.port_name, %remote, %local,
                    len = data.len(), "received UI data"
                );
            }
            Indication::Error { code } => {
                warn!(port = %self.port_name, %remote, %local, %code, "link error");
                if let Some(fatal) = code.fatal() {
                    let why = match fatal {
                        Fatal::RetriesExhausted => session::Closed::Timeout,
                        Fatal::NoMachine => session::Closed::LinkFailure,
                    };
                    self.close_session(why);
                } else if matches!(code, ErrorCode::F) {
                    // The peer's SABM(E) on a link that was up: the
                    // link is up again, from zero.
                    self.reset_session(session::Reset::Remote);
                }
            }
            Indication::DataRequestRejected { pid, data } => {
                // The window is full or the peer is busy.  We keep the
                // piece and offer it again when the window opens;
                // offer_held puts it back at the front.
                debug!(
                    port = %self.port_name, %remote, %local,
                    len = data.len(), "transmit window would not take it yet"
                );
                self.refused = Some((pid, data));
            }
        }
    }

    /// Tell the session, and the router, the link is down, once.
    fn close_session(&mut self, why: session::Closed) {
        self.session_connected = false;
        self.pending_reset = None;
        self.disconnect_when_sent = false;
        if let Some(attached) = self.session.take() {
            attached.send_closed(why);
        }
        if let Some(router) = self.netrom.take() {
            router.send_closed(why);
        }
        if let Some(rose) = self.rose.take() {
            rose.send_closed(why);
        }
        // Nothing left to send it to.
        self.held.clear();
    }
}

// ---------------------------------------------------------------------------
// Timer management
// ---------------------------------------------------------------------------

impl LinkThread {
    fn apply_timer(&mut self, tc: TimerControl) {
        self.apply_timer_at(tc, Instant::now());
    }

    /// Timer application with explicit `now` for testability.
    fn apply_timer_at(&mut self, tc: TimerControl, now: Instant) {
        match tc {
            TimerControl::Start(id, dur) => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %id, duration_ms = dur.as_millis() as u64, "timer start"
                );
                let seq = self.next_timer_seq();
                self.timers.insert((now + dur, seq), id);
            }
            TimerControl::Stop(id) => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %id, "timer stop"
                );
                self.cancel_timer(id);
            }
            TimerControl::Restart(id, dur) => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %id, duration_ms = dur.as_millis() as u64, "timer restart"
                );
                self.cancel_timer(id);
                let seq = self.next_timer_seq();
                self.timers.insert((now + dur, seq), id);
            }
        }
    }

    /// Remove all timer entries with the given ID.
    fn cancel_timer(&mut self, id: TimerId) {
        self.timers.retain(|_, t| *t != id);
    }

    fn next_timer_seq(&mut self) -> u64 {
        let seq = self.timer_seq;
        self.timer_seq += 1;
        seq
    }

    /// Handle a DCD state change.
    ///
    /// Direwolf model: on DCD active, record the timestamp.  On DCD
    /// clear, shift T1 deadlines forward by the DCD duration so that
    /// the peer gets the remaining clear-channel time to respond.
    /// T3 is not paused (minutes-scale idle supervision).
    fn on_dcd_change(&mut self, active: bool) {
        self.on_dcd_change_at(active, Instant::now());
    }

    /// DCD change with explicit `now` for testability.
    fn on_dcd_change_at(&mut self, active: bool, now: Instant) {
        if active == self.dcd_active {
            return; // no edge
        }
        self.dcd_active = active;

        if active {
            self.dcd_since = Some(now);
            debug!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "DCD active — T1 paused"
            );
        } else {
            // Resume: shift T1 deadlines forward by DCD duration.
            if let Some(since) = self.dcd_since.take() {
                let paused_for = now.saturating_duration_since(since);
                let old = std::mem::take(&mut self.timers);
                for ((deadline, seq), id) in old {
                    let new_deadline = if id == TimerId::T1 {
                        deadline + paused_for
                    } else {
                        deadline
                    };
                    self.timers.insert((new_deadline, seq), id);
                }
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    paused_ms = paused_for.as_millis() as u64,
                    "DCD clear — T1 resumed"
                );
            }
        }
    }

    fn fire_expired_timers(&mut self) {
        self.fire_expired_timers_at(Instant::now());
    }

    /// Fire timers with explicit `now` for testability.
    fn fire_expired_timers_at(&mut self, now: Instant) {
        // Suppress T1 firing while DCD is active.
        if self.dcd_active {
            // Still fire T2 and T3 (not paused).
            let expired: Vec<_> = self
                .timers
                .range(..=(now, u64::MAX))
                .filter(|&(_, id)| *id != TimerId::T1)
                .map(|(&k, &v)| (k, v))
                .collect();
            for (comp_key, timer_id) in expired {
                self.timers.remove(&comp_key);
                crate::metrics::record_timer_fire(&self.port_name, &timer_id.to_string());
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %timer_id, "timer fired (DCD active, non-T1)"
                );
                let event = match timer_id {
                    TimerId::T1 => unreachable!(),
                    TimerId::T2 => Event::T2Expired,
                    TimerId::T3 => Event::T3Expired,
                    TimerId::Lifetime => Event::LifetimeExpired,
                };
                self.handle_event(event);
            }
            return;
        }
        // Collect expired entries to avoid borrow conflict.
        let expired: Vec<_> = self
            .timers
            .range(..=(now, u64::MAX))
            .map(|(&comp_key, &timer_id)| (comp_key, timer_id))
            .collect();

        for (comp_key, timer_id) in expired {
            self.timers.remove(&comp_key);
            crate::metrics::record_timer_fire(&self.port_name, &timer_id.to_string());
            debug!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                timer = %timer_id, "timer fired"
            );
            let event = match timer_id {
                TimerId::T1 => Event::T1Expired,
                TimerId::T2 => Event::T2Expired,
                TimerId::T3 => Event::T3Expired,
                TimerId::Lifetime => Event::LifetimeExpired,
            };
            self.handle_event(event);
        }
    }

    fn nearest_timeout(&self) -> Duration {
        self.nearest_timeout_at(Instant::now())
    }

    /// Nearest timeout with explicit `now` for testability.
    fn nearest_timeout_at(&self, now: Instant) -> Duration {
        self.timers
            .keys()
            .next()
            .map(|&(deadline, _)| deadline.saturating_duration_since(now))
            .unwrap_or(Duration::MAX)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::session::UP_CAPACITY;
    use bytes::Bytes;
    use protocol::ax25::Frame;
    use protocol::ax25::frame::UnnumberedKind;
    use protocol::ax25::state::{NegotiatedParams, WindowSize};
    use protocol::ax25::{
        ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind, Version,
    };
    use protocol::hamaddr::HamAddr;
    use protocol::station;

    use super::*;
    use crate::port;
    use crate::switch::LinkParams;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    /// Build a test Mac with a "vhf" port and its transmit channel.
    fn test_mac(tx: crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac> {
        Arc::new(port::Mac::new(
            "vhf".into(),
            "tw".into(),
            "2m".into(),
            test_id("NJ7P"),
            vec![HamAddr::try_from_callsign("NJ7P").unwrap()],
            vec![],
            None,
            NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            NonZeroU32::new(1200).unwrap(),
            Duration::from_secs(600),
            BTreeMap::new(),
            tx,
        ))
    }

    fn test_link_params() -> LinkParams {
        use protocol::ax25::state::WindowSize;
        LinkParams {
            params: NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            baud_rate: NonZeroU32::new(1200).unwrap(),
            kill_timeout: Duration::from_secs(600),
            frame_lifetime: None,
            dama_slave: false,
            version: Version::Auto,
        }
    }

    /// The port's end of a link's frame channel, taking frames as
    /// tests build them: the link thread reads what came off the wire.
    struct FrameTx(crossbeam_channel::Sender<Addressed>);

    impl FrameTx {
        fn send(&self, frame: Frame) -> Result<(), crossbeam_channel::SendError<Addressed>> {
            self.0
                .send(Addressed::parse(&frame.encode()).expect("a frame encodes to a frame"))
        }
    }

    /// Build a LinkThread with a "vhf" port and return the frame_tx sender
    /// plus the port's receive channel (where transmitted bytes appear).
    fn test_link_thread() -> (
        LinkThread,
        FrameTx,
        crossbeam_channel::Receiver<Bytes>,
        crossbeam_channel::Receiver<switch::Command>,
    ) {
        test_link_thread_speaking(test_link_params())
    }

    /// A link thread whose link starts from `params`.
    fn test_link_thread_speaking(
        params: LinkParams,
    ) -> (
        LinkThread,
        FrameTx,
        crossbeam_channel::Receiver<Bytes>,
        crossbeam_channel::Receiver<switch::Command>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(port::num(1), test_mac(port_tx));
        let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        let (frame_tx, frame_rx) = crossbeam_channel::unbounded();
        let frame_tx = FrameTx(frame_tx);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        let lt = LinkThread::new(
            key,
            port::num(1),
            "vhf".into(),
            switch::Inbox {
                frames: frame_rx,
                attach: crossbeam_channel::never(),
                control: crossbeam_channel::never(),
            },
            params,
            switch,
            &switch::Origin::Inbound {
                via: std::vec::Vec::new(),
                admitted: switch::Admitted::TextService,
            },
        );
        (lt, frame_tx, port_rx, mgmt_rx)
    }

    /// Create a SABM command frame: N7LEM -> NJ7P.
    fn sabm_frame() -> Frame {
        Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            Poll::Poll,
        )
    }

    fn disc_frame() -> Frame {
        Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            UnnumberedKind::Disc,
            Poll::Poll,
        )
    }

    #[test]
    fn link_thread_construction() {
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::bounded(16);
        let ports = Arc::new(BTreeMap::new());
        let switch = switch::Handle::new(ports, test_id("NJ7P"), mgmt_tx);
        let (_frame_tx, frame_rx) = crossbeam_channel::bounded(16);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        let lt = LinkThread::new(
            key,
            port::num(1),
            "vhf".into(),
            switch::Inbox {
                frames: frame_rx,
                attach: crossbeam_channel::never(),
                control: crossbeam_channel::never(),
            },
            test_link_params(),
            switch,
            &switch::Origin::Inbound {
                via: std::vec::Vec::new(),
                admitted: switch::Admitted::TextService,
            },
        );

        assert_eq!(lt.port_name(), "vhf");
        assert_eq!(*lt.key(), key);
    }

    #[test]
    fn link_thread_processes_sabm() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // Send SABM (peer wants to connect).
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        // Link should have sent a UA response on the port channel.
        let response_bytes = port_rx.try_recv().expect("expected UA on port channel");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");

        // UA is an unnumbered response.
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            ),
            "expected UA response, got {:?}",
            response.control()
        );

        // Link should now be Connected (not Disconnected).
        assert!(
            !matches!(lt.link, Link::Disconnected(_)),
            "link should be connected after SABM"
        );
    }

    #[test]
    fn link_thread_timer_fires() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // Establish connection via SABM.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        // Drain the UA response.
        let _ = port_rx.try_recv();

        // T3 timer should be set after connection.  Find its deadline.
        assert!(!lt.timers.is_empty(), "T3 timer should exist after connect");
        let has_t3 = lt.timers.values().any(|t| *t == TimerId::T3);
        assert!(has_t3, "T3 timer should be started after SABM accept");

        // Fire T3 by advancing past its deadline.
        // T3 = 180s, matching from_config above.
        let t3_duration = Duration::from_secs(180);
        let now = Instant::now() + t3_duration + Duration::from_millis(1);
        lt.fire_expired_timers_at(now);

        // T3 expiry should produce an RR enquiry (P=1).
        let response_bytes = port_rx
            .try_recv()
            .expect("expected RR enquiry after T3 expiry");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::S {
                    kind: protocol::ax25::frame::SupervisoryKind::Rr,
                    ..
                }
            ),
            "expected RR enquiry after T3, got {:?}",
            response.control()
        );
    }

    #[test]
    fn link_thread_graceful_shutdown_sends_disc() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // Establish connection via SABM.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        // Drain the UA response.
        let _ = port_rx.try_recv();

        // Graceful shutdown should send DISC.
        lt.graceful_shutdown();

        let response_bytes = port_rx
            .try_recv()
            .expect("expected DISC after graceful shutdown");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                }
            ),
            "expected DISC frame, got {:?}",
            response.control()
        );
    }

    // -- timer management --

    #[test]
    fn nearest_timeout_empty() {
        let (lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();
        assert_eq!(lt.nearest_timeout_at(now), Duration::MAX);
    }

    #[test]
    fn nearest_timeout_with_timers() {
        let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T3, Duration::from_millis(500)),
            now,
        );

        let timeout = lt.nearest_timeout_at(now);
        assert_eq!(timeout, Duration::from_millis(100));
    }

    #[test]
    fn apply_timer_start_and_stop() {
        let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );
        assert_eq!(lt.timers.len(), 1);
        let (&(deadline, _seq), &timer_id) = lt.timers.iter().next().unwrap();
        assert_eq!(deadline, now + Duration::from_millis(100));
        assert_eq!(timer_id, TimerId::T1);

        lt.apply_timer_at(TimerControl::Stop(TimerId::T1), now);
        assert!(lt.timers.is_empty());
        assert_eq!(lt.nearest_timeout_at(now), Duration::MAX);
    }

    #[test]
    fn apply_timer_restart() {
        let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );

        let later = now + Duration::from_millis(50);
        lt.apply_timer_at(
            TimerControl::Restart(TimerId::T1, Duration::from_millis(200)),
            later,
        );

        // Should have exactly one timer entry after restart.
        assert_eq!(lt.timers.len(), 1);

        // Deadline should reflect the restart: later + 200ms, not now + 100ms.
        let (&(deadline, _seq), &timer_id) = lt.timers.iter().next().unwrap();
        assert_eq!(deadline, later + Duration::from_millis(200));
        assert_eq!(timer_id, TimerId::T1);

        // nearest_timeout from `later` should be 200ms.
        assert_eq!(lt.nearest_timeout_at(later), Duration::from_millis(200));
    }

    #[test]
    fn fire_expired_timers_only_fires_due() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        // Establish a connection so timer events are meaningful.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        // Drain the UA response.
        let _ = port_rx.try_recv();

        // Clear state-machine-produced timers so we control the setup.
        lt.timers.clear();

        // Insert two timers: T1 at 100ms, T3 at 500ms.
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T3, Duration::from_millis(500)),
            now,
        );
        assert_eq!(lt.timers.len(), 2);

        // Fire at now+200ms — only T1 should fire.
        let fire_time = now + Duration::from_millis(200);
        lt.fire_expired_timers_at(fire_time);

        // T1 fired — the state machine processed T1Expired and may have
        // produced a frame (and possibly restarted T1 with a new deadline).
        // The key invariant: T3 at now+500ms was NOT fired.
        let t3_present = lt.timers.iter().any(|(&(deadline, _), &id)| {
            id == TimerId::T3 && deadline == now + Duration::from_millis(500)
        });
        assert!(
            t3_present,
            "T3 at original deadline should still be pending"
        );

        // The original T1 at now+100ms must have been consumed (any new T1
        // added by the state machine will have a deadline after fire_time).
        let stale_t1 = lt
            .timers
            .iter()
            .any(|(&(deadline, _), &id)| id == TimerId::T1 && deadline <= fire_time);
        assert!(!stale_t1, "original T1 should have been consumed");

        // T1 firing should have dispatched T1Expired, producing a
        // supervisory frame (P=1 enquiry).
        let response_bytes = port_rx
            .try_recv()
            .expect("T1 expiry should produce a transmitted frame");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::S { .. }
            ),
            "expected supervisory frame from T1 expiry, got {:?}",
            response.control()
        );
    }

    // -- DCD timer pausing --

    #[test]
    fn dcd_active_suppresses_t1_firing() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        // Establish connection.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        let _ = port_rx.try_recv(); // drain UA

        // Set up a T1 timer.
        lt.timers.clear();
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );

        // DCD goes active before T1 expires.
        lt.on_dcd_change_at(true, now + Duration::from_millis(50));

        // Fire at T1's original deadline — T1 should NOT fire.
        lt.fire_expired_timers_at(now + Duration::from_millis(200));
        assert!(
            port_rx.try_recv().is_err(),
            "T1 should not fire while DCD is active"
        );

        // T1 should still be in the timer store (not consumed).
        assert!(
            lt.timers.values().any(|&id| id == TimerId::T1),
            "T1 should still be pending"
        );
    }

    #[test]
    fn dcd_clear_shifts_t1_deadline() {
        let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        // T1 at now+100ms.
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );

        // DCD active at now+50ms (T1 has 50ms remaining).
        lt.on_dcd_change_at(true, now + Duration::from_millis(50));

        // DCD clear at now+2050ms (2 seconds of DCD).
        lt.on_dcd_change_at(false, now + Duration::from_millis(2050));

        // T1 deadline should have shifted by 2000ms (DCD duration).
        // Original: now+100ms → now+100ms+2000ms = now+2100ms.
        let (&(deadline, _), &id) = lt.timers.iter().next().unwrap();
        assert_eq!(id, TimerId::T1);
        assert_eq!(deadline, now + Duration::from_millis(2100));
    }

    #[test]
    fn dcd_does_not_shift_t3() {
        let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        // T1 at now+100ms, T3 at now+500ms.
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T3, Duration::from_millis(500)),
            now,
        );

        // DCD active for 1000ms.
        lt.on_dcd_change_at(true, now + Duration::from_millis(50));
        lt.on_dcd_change_at(false, now + Duration::from_millis(1050));

        // T1 shifted by 1000ms: now+100ms → now+1100ms.
        // T3 NOT shifted: still at now+500ms.
        let t1_deadline = lt
            .timers
            .iter()
            .find(|&(_, id)| *id == TimerId::T1)
            .map(|(&(d, _), _)| d)
            .unwrap();
        let t3_deadline = lt
            .timers
            .iter()
            .find(|&(_, id)| *id == TimerId::T3)
            .map(|(&(d, _), _)| d)
            .unwrap();

        assert_eq!(t1_deadline, now + Duration::from_millis(1100));
        assert_eq!(t3_deadline, now + Duration::from_millis(500));
    }

    #[test]
    fn dcd_duplicate_edges_ignored() {
        let (mut lt, _frame_tx, _port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );

        // Two active edges — second is a no-op.
        lt.on_dcd_change_at(true, now + Duration::from_millis(10));
        lt.on_dcd_change_at(true, now + Duration::from_millis(20));

        // Clear.
        lt.on_dcd_change_at(false, now + Duration::from_millis(1010));

        // DCD duration should be 1000ms (from first edge), not 990ms.
        let (&(deadline, _), _) = lt.timers.iter().next().unwrap();
        assert_eq!(deadline, now + Duration::from_millis(1100));
    }

    #[test]
    fn t1_fires_immediately_after_dcd_clear_when_expired() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let now = Instant::now();

        // Establish connection.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        let _ = port_rx.try_recv(); // drain UA
        lt.timers.clear();

        // T1 at now+100ms.
        lt.apply_timer_at(
            TimerControl::Start(TimerId::T1, Duration::from_millis(100)),
            now,
        );

        // DCD active at now+50ms (50ms remaining on T1).
        lt.on_dcd_change_at(true, now + Duration::from_millis(50));

        // DCD clear at now+5050ms (5 seconds of DCD).
        // T1 shifts to now+100ms+5000ms = now+5100ms.
        lt.on_dcd_change_at(false, now + Duration::from_millis(5050));

        // Fire at now+5100ms — T1 should fire now.
        lt.fire_expired_timers_at(now + Duration::from_millis(5101));
        assert!(
            port_rx.try_recv().is_ok(),
            "T1 should fire after DCD clear + remaining time"
        );
    }

    // -- effects processing --

    #[test]
    fn process_effects_empty() {
        let (mut lt, _frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        lt.process_effects(Effects::EMPTY);

        // No frame transmitted, no timers started.
        assert!(port_rx.try_recv().is_err(), "no bytes on port channel");
        assert!(lt.timers.is_empty());
    }

    #[test]
    fn process_effects_transmit() {
        let (mut lt, _frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        let frame = Frame::command_u(
            test_id("N7LEM"),
            test_id("NJ7P"),
            UnnumberedKind::Ua,
            Poll::NoPoll,
        );
        let expected_bytes = frame.encode();

        let effects = Effects {
            transmit: vec![frame],
            timers: Timers::None,
            indications: Vec::new(),
        };
        lt.process_effects(effects);

        let transmitted = port_rx.try_recv().expect("expected bytes on port channel");
        assert_eq!(&transmitted[..], &expected_bytes[..]);
    }

    // -- link lifecycle --

    #[test]
    fn link_lifecycle_connect_disconnect() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // 1. SABM from peer -> UA response, link becomes Connected.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        assert!(
            !matches!(lt.link, Link::Disconnected(_)),
            "link should be connected after SABM"
        );

        let ua_bytes = port_rx.try_recv().expect("expected UA response");
        let ua = Frame::parse(&ua_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                ua.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            ),
            "expected UA, got {:?}",
            ua.control()
        );

        // 2. DISC from peer -> UA response, link returns to Disconnected.
        let disc = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            UnnumberedKind::Disc,
            Poll::Poll,
        );
        frame_tx.send(disc).unwrap();
        assert!(lt.process_one());

        let disc_ua_bytes = port_rx.try_recv().expect("expected UA for DISC");
        let disc_ua = Frame::parse(&disc_ua_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                disc_ua.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            ),
            "expected UA for DISC, got {:?}",
            disc_ua.control()
        );

        assert!(
            matches!(lt.link, Link::Disconnected(_)),
            "link should be Disconnected after DISC"
        );

        // Timers should be cleared after disconnect.
        assert!(
            lt.timers.is_empty(),
            "timers should be cleared after disconnect"
        );
    }
    // -----------------------------------------------------------------
    // A link and its session
    //
    // These say what a link owes the session using it: deliver what
    // arrives, deliver what it is given, and tell the peer to wait when
    // the session stops reading rather than buffering without bound.
    // -----------------------------------------------------------------

    use crate::session::{self, Closed, Received, Reset};
    use protocol::ax25::Pid;

    /// A link with a session attached, not yet connected.
    fn test_link_thread_with_session() -> (
        LinkThread,
        FrameTx,
        crossbeam_channel::Receiver<Bytes>,
        session::Session,
    ) {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (attachment, session) = session::attach();
        lt.attach(attachment);
        (lt, frame_tx, port_rx, session)
    }

    /// A link with a session attached, connected and its UA drained.
    fn connected_with_session() -> (
        LinkThread,
        FrameTx,
        crossbeam_channel::Receiver<Bytes>,
        session::Session,
    ) {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (attachment, session) = session::attach();
        lt.attach(attachment);
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");
        (lt, frame_tx, port_rx, session)
    }

    /// An I-frame from N7LEM with `info` as sequence `ns`.
    fn i_frame(ns: u8, info: &[u8]) -> Frame {
        Frame::command_i(
            test_id("NJ7P"),
            test_id("N7LEM"),
            Seq::new(ns, Modulus::Mod8).unwrap(),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            Pid::NoLayer3,
            info,
        )
    }

    /// The control field of every frame waiting on the wire, in order.
    fn controls(port_rx: &crossbeam_channel::Receiver<Bytes>) -> Vec<ControlField> {
        let mut fields = Vec::new();
        while let Ok(raw) = port_rx.try_recv() {
            let frame = Frame::parse(&raw).expect("valid AX.25 frame");
            fields.push(*frame.control());
        }
        fields
    }

    /// The receive window `test_link_params` gives a link.
    const WINDOW: usize = 4;

    fn rnr(nr: u8) -> ControlField {
        ControlField::S {
            kind: SupervisoryKind::Rnr,
            nr: Seq::new(nr, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    }

    fn rr(nr: u8) -> ControlField {
        ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(nr, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::NotFinal),
        }
    }

    fn data_x() -> Option<Received> {
        Some(Received::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(b"x"),
        })
    }

    #[test]
    fn a_link_that_comes_up_tells_its_session() {
        let (_lt, _frame_tx, _port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));
    }

    #[test]
    fn data_off_the_wire_reaches_the_session() {
        let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        frame_tx.send(i_frame(0, b"HELLO")).unwrap();
        assert!(lt.process_one());

        assert_eq!(
            session.try_recv(),
            Some(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"HELLO")
            })
        );
    }

    #[test]
    fn a_session_that_stops_reading_tells_the_peer_to_wait() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // The session reads nothing from here on.  Its channel takes
        // UP_CAPACITY frames and the receive window WINDOW more.  Each
        // is acknowledged as it arrives, and T2 is what says so, so
        // nothing goes out while there is still room.
        let fills = UP_CAPACITY + WINDOW - 1;
        for n in 0..fills {
            frame_tx.send(i_frame((n % 8) as u8, b"x")).unwrap();
            assert!(lt.process_one());
            assert_eq!(
                controls(&port_rx),
                vec![],
                "frame {n} is taken without a word"
            );
        }

        // The one that fills the window says so, and says it before a
        // frame has to be refused.  N(R) counts everything received,
        // read or not: what the peer must not do is send more.
        for n in fills..(fills + 3) {
            frame_tx.send(i_frame((n % 8) as u8, b"x")).unwrap();
            assert!(lt.process_one());
            assert_eq!(
                controls(&port_rx),
                vec![rnr(((fills + 1) % 8) as u8)],
                "frame {n} draws RNR"
            );
        }
        assert_eq!(
            session.try_recv(),
            data_x(),
            "and the session still has its channel to read"
        );
    }

    #[test]
    fn a_session_that_starts_reading_again_lets_the_peer_continue() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));
        let fills = UP_CAPACITY + WINDOW - 1;
        for n in 0..=fills {
            frame_tx.send(i_frame((n % 8) as u8, b"x")).unwrap();
            assert!(lt.process_one());
        }
        assert_eq!(controls(&port_rx), vec![rnr(((fills + 1) % 8) as u8)]);

        // The session reads what its channel holds: UP_CAPACITY
        // frames, no more.
        for _ in 0..UP_CAPACITY {
            assert_eq!(session.try_recv(), data_x());
        }
        assert_eq!(session.try_recv(), None);

        // The link drains the window into the room that made.  The
        // first frame out withdraws the RNR, at the N(R) the RNR
        // named: what changed is that there is room, not what we have.
        lt.drain_to_session();
        assert_eq!(controls(&port_rx), vec![rr(((fills + 1) % 8) as u8)]);
        for _ in 0..WINDOW {
            assert_eq!(session.try_recv(), data_x());
        }
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn what_arrives_is_acknowledged_when_t2_expires() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // Two frames arrive and reach the session.  Nothing goes back
        // at once: T2 is the wait that lets the acknowledgment ride
        // with whatever we send next.
        for n in 0..2u8 {
            frame_tx.send(i_frame(n, b"x")).unwrap();
            assert!(lt.process_one());
        }
        assert_eq!(controls(&port_rx), vec![]);
        assert_eq!(session.try_recv(), data_x());
        assert_eq!(session.try_recv(), data_x());

        // Nothing was sent, so T2 says it alone, and once.
        lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(1));
        assert_eq!(controls(&port_rx), vec![rr(2)]);
        lt.fire_expired_timers_at(Instant::now() + Duration::from_secs(2));
        assert_eq!(controls(&port_rx), vec![]);
    }

    #[test]
    fn a_session_attached_to_a_link_already_up_is_told_at_once() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");

        let (attachment, mut session) = session::attach();
        lt.attach(attachment);
        assert_eq!(session.try_recv(), Some(Received::Connected));
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn dropping_the_session_takes_the_link_down() {
        let (mut lt, frame_tx, port_rx, session) = connected_with_session();
        drop(session);
        lt.process_requests();
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }]
        );
        assert!(
            !lt.finished(),
            "the link waits for the peer to answer the DISC"
        );

        frame_tx
            .send(Frame::response_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                UnnumberedKind::Ua,
                Final::Final,
            ))
            .unwrap();
        assert!(lt.process_one());
        assert!(lt.finished(), "and then has nothing left to do");
    }

    #[test]
    fn a_link_taken_down_at_shutdown_tells_its_session_why() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // The switch clears the link table at shutdown: the frame
        // channel closes, the link sends DISC and ends, and the
        // session is told the engine is shutting down.
        drop(frame_tx);
        lt.run();
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }]
        );
        assert_eq!(
            session.try_recv(),
            Some(Received::Closed(Closed::EngineShutdown))
        );
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn a_disconnect_waits_for_what_the_session_wrote_to_be_acknowledged() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // The session writes a greeting and is done with the link.
        session
            .send(Pid::NoLayer3, Bytes::from_static(b"greeting"))
            .unwrap();
        lt.process_requests();
        assert_eq!(i_frame_info(&port_rx), b"greeting");
        session.disconnect().unwrap();
        lt.process_requests();
        assert_eq!(
            controls(&port_rx),
            vec![],
            "DISC waits for the greeting the peer has not acknowledged"
        );
        assert!(matches!(lt.link, Link::Connected(_)));

        // The peer acknowledges it: the link may come down now.
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                Seq::new(1, Modulus::Mod8).unwrap(),
                Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }]
        );
    }

    #[test]
    fn a_disconnect_waits_for_what_the_peer_would_not_take_yet() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // The peer says it is busy, so the write stays held: the
        // transmit window will not take it.
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rnr,
                Seq::zero(Modulus::Mod8),
                Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        session
            .send(Pid::NoLayer3, Bytes::from_static(b"greeting"))
            .unwrap();
        session.disconnect().unwrap();
        lt.process_requests();
        assert_eq!(i_frames_of(&port_rx), vec![], "the peer is busy");
        assert_eq!(
            controls(&port_rx),
            vec![],
            "DISC waits for a greeting that has not gone at all"
        );

        // The peer is ready again: the greeting goes.  The goodbye
        // behind it is read only now, since a link holding a piece the
        // window refused does not read its session's channel.
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                Seq::zero(Modulus::Mod8),
                Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        assert_eq!(i_frame_info(&port_rx), b"greeting");
        lt.process_requests();
        assert_eq!(
            controls(&port_rx),
            vec![],
            "DISC waits for the greeting to be acknowledged"
        );

        // The peer acknowledges it: the DISC follows.
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                Seq::new(1, Modulus::Mod8).unwrap(),
                Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }]
        );
    }

    #[test]
    fn a_link_whose_session_only_writes_is_not_reaped() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));
        let kill = test_link_params().kill_timeout;

        // The connection is long past: nothing has arrived since.
        lt.last_data = Some(Instant::now() - kill);

        // The session writes, and the peer takes it.  That is
        // activity: the link is in use.
        session
            .send(Pid::NoLayer3, Bytes::from_static(b"x"))
            .unwrap();
        lt.process_requests();
        assert_eq!(i_frame_info(&port_rx), b"x");
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                Seq::new(1, Modulus::Mod8).unwrap(),
                Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        let written_at = Instant::now();

        lt.reap_if_idle_at(written_at + Duration::from_secs(1));
        assert_eq!(controls(&port_rx), vec![], "a link in use is not reaped");

        // Past the kill timeout from the write: the link is reaped.
        lt.reap_if_idle_at(written_at + kill + Duration::from_secs(1));
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }],
            "an idle link is reaped"
        );
    }

    #[test]
    fn data_that_arrives_during_recovery_reaches_the_session() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // T3 expires: the link polls and is in timer recovery.
        let t3 = Duration::from_secs(180);
        lt.fire_expired_timers_at(Instant::now() + t3 + Duration::from_millis(1));
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: PollFinal::Poll(Poll::Poll),
            }]
        );
        assert!(matches!(lt.link, Link::TimerRecovery(_)));

        // The peer sends data before it answers the poll.  It is the
        // session's now, not after recovery.
        frame_tx.send(i_frame(0, b"x")).unwrap();
        assert!(lt.process_one());
        assert_eq!(session.try_recv(), data_x());
        assert!(matches!(lt.link, Link::TimerRecovery(_)));
    }

    // --- Segmentation and compression, above the window ---

    fn params_at(modulus: Modulus, compression: bool) -> LinkParams {
        let mut params = test_link_params();
        params.params = NegotiatedParams::from_config(
            WindowSize::new(4, modulus).unwrap(),
            256,
            Duration::from_millis(3000),
            Duration::from_millis(500),
            Duration::from_secs(180),
            10,
            NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
        )
        .with_compression(compression);
        params
    }

    /// A link at `modulus` with a session, connected by the peer's
    /// SABM or SABME and its UA drained.
    fn connected_at(
        modulus: Modulus,
        compression: bool,
    ) -> (
        LinkThread,
        FrameTx,
        crossbeam_channel::Receiver<Bytes>,
        session::Session,
    ) {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) =
            test_link_thread_speaking(params_at(modulus, compression));
        let (attachment, mut session) = session::attach();
        lt.attach(attachment);
        let kind = match modulus {
            Modulus::Mod8 => UnnumberedKind::Sabm,
            Modulus::Mod128 => UnnumberedKind::Sabme,
        };
        frame_tx
            .send(Frame::command_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                kind,
                Poll::Poll,
            ))
            .unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA");
        assert_eq!(session.try_recv(), Some(Received::Connected));
        (lt, frame_tx, port_rx, session)
    }

    /// Every I-frame waiting on the wire as (PID, info), in order.
    fn i_frames(
        port_rx: &crossbeam_channel::Receiver<Bytes>,
        modulus: Modulus,
    ) -> Vec<(Pid, Bytes)> {
        let mut out = Vec::new();
        while let Ok(raw) = port_rx.try_recv() {
            let frame = Frame::parse_with_modulus(&raw, modulus).expect("valid AX.25 frame");
            if matches!(frame.control(), ControlField::I { .. }) {
                out.push((
                    frame.pid().expect("an I-frame has a PID"),
                    frame.info().clone(),
                ));
            }
        }
        out
    }

    /// The peer's I-frames, numbered from `ns`, one per piece.
    fn peer_i_frames(pieces: &[(Pid, Bytes)], modulus: Modulus) -> Vec<Frame> {
        pieces
            .iter()
            .enumerate()
            .map(|(n, (pid, data))| {
                Frame::command_i(
                    test_id("NJ7P"),
                    test_id("N7LEM"),
                    Seq::new(n as u8, modulus).unwrap(),
                    Seq::zero(modulus),
                    Poll::NoPoll,
                    *pid,
                    data,
                )
            })
            .collect()
    }

    #[test]
    fn a_write_above_the_i_field_goes_out_in_segments_on_a_v22_link() {
        let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod128, false);
        let data = Bytes::from(vec![b'x'; 257]);
        session.send(Pid::NoLayer3, data.clone()).unwrap();
        lt.process_requests();
        let expected = protocol::ax25::segment::SegmentSession::new()
            .segment_outbound(Pid::NoLayer3, &data, 256)
            .unwrap();
        assert_eq!(expected.len(), 2, "257 bytes are two segments at 256");
        assert_eq!(i_frames(&port_rx, Modulus::Mod128), expected);
    }

    #[test]
    fn a_write_above_the_i_field_is_split_plainly_on_a_v20_link() {
        let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod8, false);
        let data = vec![b'y'; 300];
        session
            .send(Pid::NoLayer3, Bytes::from(data.clone()))
            .unwrap();
        lt.process_requests();
        assert_eq!(
            i_frames(&port_rx, Modulus::Mod8),
            vec![
                (Pid::NoLayer3, Bytes::copy_from_slice(&data[..256])),
                (Pid::NoLayer3, Bytes::copy_from_slice(&data[256..])),
            ],
            "v2.0 has no segmenter: the write goes out in I-fields of max_info_len"
        );
    }

    #[test]
    fn segments_off_the_wire_reach_the_session_whole() {
        let (mut lt, frame_tx, _port_rx, mut session) = connected_at(Modulus::Mod128, false);
        let data = Bytes::from(vec![b'z'; 257]);
        let pieces = protocol::ax25::segment::SegmentSession::new()
            .segment_outbound(Pid::NoLayer3, &data, 256)
            .unwrap();
        for frame in peer_i_frames(&pieces, Modulus::Mod128) {
            frame_tx.send(frame).unwrap();
            assert!(lt.process_one());
        }
        assert_eq!(
            session.try_recv(),
            Some(Received::Data {
                pid: Pid::NoLayer3,
                data
            })
        );
        assert_eq!(
            session.try_recv(),
            None,
            "the segments themselves are not delivered"
        );
    }

    #[test]
    fn a_write_on_a_compressing_link_goes_out_compressed() {
        let (mut lt, _frame_tx, port_rx, session) = connected_at(Modulus::Mod128, true);
        let data = Bytes::from(vec![b'a'; 300]);
        session.send(Pid::NoLayer3, data.clone()).unwrap();
        lt.process_requests();
        let (pid, payload) =
            protocol::ax25::compress::CompressSession::new(true, 256).compress_outbound(&data);
        assert_ne!(pid, Pid::NoLayer3, "300 of one byte compress");
        let expected = protocol::ax25::segment::SegmentSession::new()
            .segment_outbound(pid, &payload, 256)
            .unwrap();
        assert_eq!(i_frames(&port_rx, Modulus::Mod128), expected);
    }

    #[test]
    fn compressed_frames_off_the_wire_reach_the_session_decompressed() {
        let (mut lt, frame_tx, _port_rx, mut session) = connected_at(Modulus::Mod128, true);
        let data = Bytes::from(vec![b'b'; 300]);
        let (pid, payload) =
            protocol::ax25::compress::CompressSession::new(true, 256).compress_outbound(&data);
        let pieces = protocol::ax25::segment::SegmentSession::new()
            .segment_outbound(pid, &payload, 256)
            .unwrap();
        for frame in peer_i_frames(&pieces, Modulus::Mod128) {
            frame_tx.send(frame).unwrap();
            assert!(lt.process_one());
        }
        assert_eq!(
            session.try_recv(),
            Some(Received::Data {
                pid: Pid::NoLayer3,
                data
            })
        );
        assert_eq!(session.try_recv(), None);
    }

    /// An I-frame from N7LEM with `pid` and `info` as sequence `ns`.
    fn i_frame_with(ns: u8, pid: Pid, info: &[u8]) -> Frame {
        Frame::command_i(
            test_id("NJ7P"),
            test_id("N7LEM"),
            Seq::new(ns, Modulus::Mod8).unwrap(),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            pid,
            info,
        )
    }

    #[test]
    fn a_netrom_frame_reaches_its_tap_while_text_waits_for_the_session() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));
        let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
        lt.taps.netrom = Some(netrom_tx);

        // The session stops reading with its channel full of text.
        for n in 0..UP_CAPACITY {
            frame_tx.send(i_frame((n % 8) as u8, b"x")).unwrap();
            assert!(lt.process_one());
        }
        assert_eq!(session.try_recv(), data_x());
        assert_eq!(session.try_recv(), data_x());
        // Read two, so the channel has room for two more text frames.

        // A NET/ROM frame arrives.  It is not the session's: it goes
        // to its tap at once, and nothing about the session stops it.
        frame_tx
            .send(i_frame_with(0, Pid::NetRom, b"nodes"))
            .unwrap();
        assert!(lt.process_one());
        let tapped = netrom_rx.try_recv().expect("tapped");
        assert_eq!(
            (tapped.key, tapped.port, &tapped.data[..]),
            (
                (test_id("N7LEM"), test_id("NJ7P")),
                port::num(1),
                &b"nodes"[..]
            )
        );
        assert!(
            tapped.session.is_some(),
            "the first NET/ROM frame brings the router its end of the link"
        );

        // Text follows: what the session's channel has room for goes
        // to it, the rest fills the window, and the one that fills it
        // draws RNR -- as does the one after, which there is no room
        // for.  N(R) counts every frame received, the NET/ROM one at
        // sequence zero included.
        for n in 1..=(3 + WINDOW) as u8 {
            frame_tx.send(i_frame(n, b"x")).unwrap();
            assert!(lt.process_one());
        }
        let rnrs = vec![rnr((4 + WINDOW as u8 - 1) % 8); 2];
        assert_eq!(controls(&port_rx), rnrs);
        assert!(netrom_rx.try_recv().is_err(), "text is not the tap's");
        for _ in 0..UP_CAPACITY {
            assert_eq!(session.try_recv(), data_x());
        }
        assert_eq!(session.try_recv(), None);
    }

    /// A tap with room for one frame: the first ROSE frame goes to it,
    /// the next wait in the receive window rather than being lost,
    /// the window filling draws RNR, and each goes as the ROSE thread
    /// makes room.
    #[test]
    fn a_full_tap_holds_rose_frames_in_the_window_and_the_peer_is_told_rnr() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (rose_tx, rose_rx) = crossbeam_channel::bounded(1);
        lt.taps.rose = Some(rose_tx);
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");

        // One fills the tap, WINDOW fill the window, and one more is
        // refused: the last two draw RNR.
        for n in 0..=(WINDOW + 1) as u8 {
            let info = format!("rose {n}");
            frame_tx
                .send(i_frame_with(n, Pid::X25Plp, info.as_bytes()))
                .unwrap();
            assert!(lt.process_one());
        }
        let refused = (WINDOW + 1) as u8;
        assert_eq!(controls(&port_rx), vec![rnr(refused), rnr(refused)]);
        let first = rose_rx.try_recv().expect("the first is tapped");
        assert_eq!(&first.data[..], b"rose 0");
        assert!(rose_rx.try_recv().is_err(), "the rest wait in the window");

        // The ROSE thread reads; each read lets the next frame go, in
        // order, none lost.
        for n in 1..=WINDOW as u8 {
            lt.drain_to_session();
            let next = rose_rx
                .try_recv()
                .expect("the next goes once the tap has room");
            assert_eq!(next.data, Bytes::from(format!("rose {n}")));
            assert!(rose_rx.try_recv().is_err());
        }
    }

    #[test]
    fn the_first_netrom_frame_brings_the_router_an_end_that_writes_down_the_link() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
        lt.taps.netrom = Some(netrom_tx);
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");

        frame_tx
            .send(i_frame_with(0, Pid::NetRom, b"first"))
            .unwrap();
        assert!(lt.process_one());
        let first = netrom_rx.try_recv().expect("tapped");
        let mut router = first.session.expect("the router's end");
        assert_eq!(router.try_recv(), Some(Received::Connected));
        frame_tx
            .send(i_frame_with(1, Pid::NetRom, b"second"))
            .unwrap();
        assert!(lt.process_one());
        let second = netrom_rx.try_recv().expect("tapped");
        assert!(second.session.is_none(), "made once per link");
        assert_eq!(&second.data[..], b"second");

        // The router writes down the link under PID 0xCF, and text is
        // still nobody's: no session was offered for it.
        router
            .send(Pid::NetRom, Bytes::from_static(b"reply"))
            .unwrap();
        lt.process_requests();
        let _ = controls(&port_rx);
        let sent = i_frames_of(&port_rx);
        assert!(sent.is_empty(), "frames were read above");
        // process_requests reads the router's channel only through the
        // session's; drive the router's requests the way run() does.
        lt.handle_request(session::Request::Data {
            pid: Pid::NetRom,
            data: Bytes::from_static(b"reply"),
        });
        lt.offer_held();
        assert_eq!(
            i_frames_of(&port_rx),
            vec![(Pid::NetRom, Bytes::from_static(b"reply"))]
        );

        // The router lets go: with no session, the link comes down,
        // and the router's end hears it.
        drop(router);
        lt.drain_to_session();
        assert!(controls(&port_rx).iter().any(|c| matches!(
            c,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                ..
            }
        )));
    }

    fn i_frames_of(port_rx: &crossbeam_channel::Receiver<Bytes>) -> Vec<(Pid, Bytes)> {
        i_frames(port_rx, Modulus::Mod8)
    }

    #[test]
    fn a_session_served_on_a_running_link_is_told_it_is_up_and_a_second_is_told_busy() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA");

        let (first, mut first_session) = session::attach();
        lt.serve(switch::Served::Session(first));
        assert_eq!(first_session.try_recv(), Some(Received::Connected));
        let (second, mut second_session) = session::attach();
        lt.serve(switch::Served::Session(second));
        assert_eq!(
            second_session.try_recv(),
            Some(Received::Closed(session::Closed::AlreadyLinked))
        );
        // The router's end is its own slot.
        let (router, mut router_session) = session::attach();
        lt.serve(switch::Served::Router(router));
        assert_eq!(router_session.try_recv(), Some(Received::Connected));
        let (again, mut again_session) = session::attach();
        lt.serve(switch::Served::Router(again));
        assert_eq!(
            again_session.try_recv(),
            Some(Received::Closed(session::Closed::AlreadyLinked))
        );
        assert_eq!(first_session.try_recv(), None, "the first is still served");
    }

    #[test]
    fn a_session_is_refused_a_link_with_netrom_or_rose_on_it() {
        refuses_a_session_beside(switch::Served::Router);
        refuses_a_session_beside(switch::Served::Rose);
    }

    /// A link up with `owner` on it: a session served on it is told
    /// the link is an internode link, and nothing goes out.
    fn refuses_a_session_beside(owner: fn(session::Attachment) -> switch::Served) {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA");
        let (end, mut owner_session) = session::attach();
        lt.serve(owner(end));
        assert_eq!(owner_session.try_recv(), Some(Received::Connected));

        let (session, mut refused) = session::attach();
        lt.serve(switch::Served::Session(session));
        assert_eq!(
            refused.try_recv(),
            Some(Received::Closed(session::Closed::InternodeLink))
        );
        assert_eq!(port_rx.try_recv().ok(), None, "nothing goes out");
    }

    #[test]
    fn text_nobody_serves_on_a_link_the_router_uses_is_dropped_and_the_link_stays() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
        lt.taps.netrom = Some(netrom_tx);
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA");
        frame_tx
            .send(i_frame_with(0, Pid::NetRom, b"nodes"))
            .unwrap();
        assert!(lt.process_one());
        let _router = netrom_rx.try_recv().expect("tapped").session;

        // Text with no listener: dropped, and what follows it still
        // reaches the router; no DISC.
        frame_tx.send(i_frame(1, b"hello?")).unwrap();
        assert!(lt.process_one());
        frame_tx
            .send(i_frame_with(2, Pid::NetRom, b"more"))
            .unwrap();
        assert!(lt.process_one());
        assert_eq!(&netrom_rx.try_recv().expect("tapped").data[..], b"more");
        assert!(!controls(&port_rx).iter().any(|c| matches!(
            c,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                ..
            }
        )));
        assert!(matches!(lt.link, Link::Connected(_)));
    }

    #[test]
    fn a_link_placed_for_netrom_tells_the_router_it_is_up_and_that_it_is_gone() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (router, mut session) = session::attach();
        lt.attach_netrom(router);
        assert_eq!(session.try_recv(), None, "not up yet");
        // The far end opens the link; the router hears it come up.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA");
        assert_eq!(session.try_recv(), Some(Received::Connected));
        // The far end takes it down; the router hears that too.
        frame_tx.send(disc_frame()).unwrap();
        assert!(lt.process_one());
        assert_eq!(
            session.try_recv(),
            Some(Received::Closed(session::Closed::Normal))
        );
    }

    #[test]
    fn a_link_a_peer_opened_offers_the_connection_when_it_comes_up() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (_listener, calls) = lt.switch.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // The peer's SABM is answered, and the connection is offered
        // to whoever listens for the address it dialled.  A caller
        // that says nothing until it is greeted is every TNC user.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");
        let call = calls.try_take().expect("the link offers the connection");
        let crate::listener::Incoming::Link {
            key, mut session, ..
        } = call
        else {
            panic!("a link, not a circuit");
        };
        assert_eq!(key, (test_id("N7LEM"), test_id("NJ7P")));
        assert_eq!(session.try_recv(), Some(Received::Connected));
        assert_eq!(session.try_recv(), None);

        // What the peer says afterwards reaches it, and nothing else
        // is offered: one connection, offered once.
        frame_tx.send(i_frame(0, b"hello")).unwrap();
        assert!(lt.process_one());
        assert_eq!(
            session.try_recv(),
            Some(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"hello")
            })
        );
        assert!(calls.try_take().is_none(), "offered once");
    }

    #[test]
    fn a_link_nobody_listens_for_waits_for_its_first_frame_to_say_what_it_is() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
        lt.taps.netrom = Some(netrom_tx);

        // Nobody is listening for the address the peer dialled, and
        // the link stays: a NET/ROM neighbour's link is claimed by its
        // first frame, not by a listener.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");
        assert_eq!(controls(&port_rx), vec![], "the link stays up");

        // Its first frame says NET/ROM, and the router takes it.
        frame_tx
            .send(i_frame_with(0, Pid::NetRom, b"nodes"))
            .unwrap();
        assert!(lt.process_one());
        assert!(netrom_rx.try_recv().is_ok(), "the router's frame");
        assert_eq!(controls(&port_rx), vec![], "and the link stays up");
    }

    #[test]
    fn text_nobody_will_take_a_session_for_ends_the_link() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");

        frame_tx.send(i_frame(0, b"hello")).unwrap();
        assert!(lt.process_one());
        assert_eq!(
            controls(&port_rx),
            vec![ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }],
            "nobody listening for the text is the link ending"
        );
    }

    #[test]
    fn a_peer_that_never_answers_ends_the_link_as_a_timeout() {
        let (mut lt, _frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));
        session
            .send(Pid::NoLayer3, Bytes::from_static(b"x"))
            .unwrap();
        lt.process_requests();
        assert_eq!(i_frame_info(&port_rx), b"x");

        // T1 expires and the link polls; nobody answers.  N2 (10)
        // polls go unanswered, and the expiry after the last is the
        // end: the link gives up without another word, and the
        // session hears a timeout.
        let poll = ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::zero(Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::Poll),
        };
        let mut now = Instant::now();
        for retry in 1..=10 {
            now += lt.nearest_timeout_at(now) + Duration::from_millis(1);
            lt.fire_expired_timers_at(now);
            assert_eq!(controls(&port_rx), vec![poll], "poll {retry}");
            assert_eq!(
                session.try_recv(),
                None,
                "still trying after {retry} expiries"
            );
        }
        now += lt.nearest_timeout_at(now) + Duration::from_millis(1);
        lt.fire_expired_timers_at(now);
        assert_eq!(controls(&port_rx), vec![], "nothing more is sent");
        assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Timeout)));
        assert!(lt.timers.is_empty(), "and no timer is left running");
    }

    #[test]
    fn a_link_still_being_set_up_is_not_finished() {
        let (mut lt, _frame_tx, _port_rx, _session) = test_link_thread_with_session();
        assert!(
            !lt.finished(),
            "a link that has not been given its chance to connect must not exit"
        );
        lt.call();
        assert!(!lt.finished(), "nor one that is calling out");
    }

    #[test]
    fn a_peer_asking_for_v22_on_a_v20_only_link_ends_it_and_the_session_hears() {
        let params = LinkParams {
            version: Version::V20,
            ..test_link_params()
        };
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
        let (attachment, mut session) = session::attach();
        lt.attach(attachment);
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // The peer resets the link asking for v2.2.  This link cannot
        // give it that, so it says so and comes down, and the session
        // is told rather than left on a link that no longer exists.
        frame_tx
            .send(Frame::command_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                UnnumberedKind::Sabme,
                Poll::Poll,
            ))
            .unwrap();
        assert!(lt.process_one());
        let raw = port_rx.try_recv().expect("a DM refusing the SABME");
        let reply = Frame::parse(&raw).expect("valid AX.25 frame");
        assert_eq!(
            reply.control(),
            &protocol::ax25::frame::ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: protocol::ax25::frame::PollFinal::Final(
                    protocol::ax25::frame::Final::Final
                ),
            }
        );
        assert_eq!(
            session.try_recv(),
            Some(Received::Closed(Closed::LinkFailure))
        );
        assert!(
            lt.finished(),
            "the link is down and the session has been told"
        );
    }

    #[test]
    fn a_peer_starting_the_link_over_tells_the_session_it_was_reset() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        // The peer's SABM on a link that is up starts it over (AX.25
        // 6.3.1).  The link answers UA and stays up; the session is
        // told it was reset, not connected again.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        port_rx.try_recv().expect("UA for the SABM");
        assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
        assert_eq!(session.try_recv(), None);
        assert!(!lt.finished(), "the link is still up");

        // The new link starts from zero, and its data reaches the
        // session.
        frame_tx.send(i_frame(0, b"again")).unwrap();
        assert!(lt.process_one());
        assert_eq!(
            session.try_recv(),
            Some(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"again"),
            })
        );
    }

    #[test]
    fn a_reset_waits_behind_what_the_session_has_not_read() {
        let (mut lt, frame_tx, port_rx, mut session) = connected_with_session();

        // The session reads nothing.  Connected took one slot; the
        // peer's frames fill the rest, and the last one stays in the
        // receive window.
        for ns in 0..8u8 {
            frame_tx.send(i_frame(ns, &[b'0' + ns])).unwrap();
            assert!(lt.process_one());
        }

        // The peer starts the link over.  The frame still in the old
        // receive window goes with it; the session has no room to be
        // told, so the link holds the Reset until it has.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());
        let ua = port_rx.try_iter().last().expect("UA for the SABM");
        let ua = Frame::parse(&ua).expect("valid AX.25 frame");
        assert!(matches!(
            ua.control(),
            ControlField::U {
                kind: UnnumberedKind::Ua,
                ..
            }
        ));
        assert!(!lt.finished(), "the link is still up");

        // When the session does read, it gets what the old link took
        // for it, in order, then the Reset, then what the new link
        // takes.
        assert_eq!(session.try_recv(), Some(Received::Connected));
        for n in 0..7u8 {
            assert_eq!(
                session.try_recv(),
                Some(Received::Data {
                    pid: Pid::NoLayer3,
                    data: Bytes::copy_from_slice(&[b'0' + n]),
                })
            );
        }
        assert_eq!(session.try_recv(), None, "the Reset waits for room");
        frame_tx.send(i_frame(0, b"new")).unwrap();
        assert!(lt.process_one());
        assert_eq!(session.try_recv(), Some(Received::Reset(Reset::Remote)));
        assert_eq!(
            session.try_recv(),
            Some(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"new"),
            })
        );
    }

    #[test]
    fn a_session_given_a_link_that_is_still_calling_waits_for_it_to_come_up() {
        // v2.0, so the peer's UA is the whole answer: a v2.2 link
        // defers its confirmation until XID settles.
        let params = LinkParams {
            version: Version::V20,
            ..test_link_params()
        };
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread_speaking(params);
        lt.call();
        port_rx.try_recv().expect("SABM for the call");

        // The session arrives while our SABM(E) is still out.  The
        // link is not up, and saying it is would have the session
        // write into a link that cannot take it.
        let (attachment, mut session) = session::attach();
        lt.attach(attachment);
        assert_eq!(session.try_recv(), None, "the link is not up yet");

        // The far end answers: now the session is told.
        frame_tx
            .send(Frame::response_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                UnnumberedKind::Ua,
                Final::Final,
            ))
            .unwrap();
        assert!(lt.process_one());
        assert_eq!(session.try_recv(), Some(Received::Connected));
    }

    #[test]
    fn a_call_through_a_digipeater_is_addressed_through_it() {
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(port::num(1), test_mac(port_tx));
        let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        let (frame_tx, frame_rx) = crossbeam_channel::unbounded();
        let frame_tx = FrameTx(frame_tx);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));
        let mut lt = LinkThread::new(
            key,
            port::num(1),
            "vhf".into(),
            switch::Inbox {
                frames: frame_rx,
                attach: crossbeam_channel::never(),
                control: crossbeam_channel::never(),
            },
            LinkParams {
                version: Version::V20,
                ..test_link_params()
            },
            switch,
            &switch::Origin::Outbound {
                via: std::vec![test_id("VK3XX"), test_id("VK2DOT")],
            },
        );
        let (attachment, mut session) = session::attach();
        lt.attach(attachment);

        // The SABM goes out addressed through the digipeaters, in the
        // order it visits them, none of them repeated yet.
        lt.call();
        let raw = port_rx.try_recv().expect("the SABM");
        let sabm = Frame::parse(&raw).expect("valid AX.25 frame");
        assert_eq!(
            sabm.digipeaters(),
            std::vec![test_id("VK3XX"), test_id("VK2DOT")]
        );

        // The answer comes back the way it went, and what we send on
        // the link takes the same road.
        frame_tx
            .send(Frame::response_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                UnnumberedKind::Ua,
                Final::Final,
            ))
            .unwrap();
        assert!(lt.process_one());
        assert_eq!(session.try_recv(), Some(Received::Connected));
        session
            .send(Pid::NoLayer3, Bytes::from_static(b"through the digi"))
            .unwrap();
        lt.process_requests();
        let raw = port_rx.try_recv().expect("the I frame");
        let i = Frame::parse(&raw).expect("valid AX.25 frame");
        assert_eq!(
            i.digipeaters(),
            std::vec![test_id("VK3XX"), test_id("VK2DOT")]
        );
    }

    #[test]
    fn a_link_that_goes_down_tells_its_session() {
        let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();
        assert_eq!(session.try_recv(), Some(Received::Connected));

        frame_tx
            .send(Frame::command_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                UnnumberedKind::Disc,
                Poll::Poll,
            ))
            .unwrap();
        assert!(lt.process_one());

        assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
    }

    #[test]
    fn a_peer_that_hangs_up_on_a_stalled_session_still_ends_the_link() {
        let (mut lt, frame_tx, _port_rx, mut session) = connected_with_session();

        // The session reads nothing.  Connected is in its channel; the
        // peer's frames fill the rest, and the last one stays in the
        // receive window.
        for ns in 0..8u8 {
            frame_tx.send(i_frame(ns, &[b'0' + ns])).unwrap();
            assert!(lt.process_one());
        }

        // The peer hangs up.  The link must come down and the thread
        // must be free to finish, whatever the session is doing.
        frame_tx
            .send(Frame::command_u(
                test_id("NJ7P"),
                test_id("N7LEM"),
                UnnumberedKind::Disc,
                Poll::Poll,
            ))
            .unwrap();
        let hanging_up = std::thread::spawn(move || {
            assert!(lt.process_one());
            lt
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            hanging_up.is_finished(),
            "the link thread must not be held by a session that is not reading"
        );
        let lt = hanging_up.join().unwrap();
        assert!(
            lt.finished(),
            "the link is down and the session has been told"
        );

        // When the session does read, it gets everything the link took
        // for it, in order, and then Closed.
        assert_eq!(session.try_recv(), Some(Received::Connected));
        for n in 0..7u8 {
            assert_eq!(
                session.try_recv(),
                Some(Received::Data {
                    pid: Pid::NoLayer3,
                    data: Bytes::copy_from_slice(&[b'0' + n]),
                })
            );
        }
        assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn data_the_link_cannot_take_yet_is_held_rather_than_dropped() {
        let (mut lt, _frame_tx, port_rx, session) = connected_with_session();

        // The transmit window is 4.  Offer more than it can hold; the
        // surplus must wait for an ack, not vanish -- and the link
        // holds one, the one the window refused; the rest stay with
        // the session, where the writer feels it.
        for n in 0..6u8 {
            session
                .send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'0' + n]))
                .unwrap();
        }
        lt.process_requests();

        assert_eq!(
            i_frame_info(&port_rx),
            b"0123",
            "only a window's worth may go out at once"
        );
        assert_eq!(
            lt.held_for_transmit(),
            1,
            "the link holds the one frame the window refused, no more"
        );
    }

    #[test]
    fn a_peer_ack_lets_the_held_frame_out() {
        let (mut lt, frame_tx, port_rx, session) = connected_with_session();
        for n in 0..6u8 {
            session
                .send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'0' + n]))
                .unwrap();
        }
        lt.process_requests();
        assert_eq!(i_frame_info(&port_rx), b"0123");
        assert_eq!(lt.held_for_transmit(), 1);

        // The peer acknowledges all four.  The frame the link held
        // goes out, and the one still with the session follows it.
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                Seq::new(4, Modulus::Mod8).unwrap(),
                Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        lt.process_requests();
        assert_eq!(i_frame_info(&port_rx), b"45");
        assert_eq!(lt.held_for_transmit(), 0);
    }

    /// The info fields of every I-frame waiting on the wire, in order.
    fn i_frame_info(port_rx: &crossbeam_channel::Receiver<Bytes>) -> Vec<u8> {
        let mut sent: Vec<u8> = Vec::new();
        while let Ok(raw) = port_rx.try_recv() {
            let frame = Frame::parse(&raw).expect("valid AX.25 frame");
            if matches!(
                frame.control(),
                protocol::ax25::frame::ControlField::I { .. }
            ) {
                sent.extend_from_slice(frame.info().as_ref());
            }
        }
        sent
    }

    /// Serve the link until the writer has had `target` sends taken,
    /// or two seconds pass.
    fn settle(lt: &mut LinkThread, sent: &std::sync::atomic::AtomicUsize, target: usize) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            lt.process_requests();
            if sent.load(std::sync::atomic::Ordering::SeqCst) >= target {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_writer_that_outruns_the_link_is_made_to_wait() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (mut lt, frame_tx, port_rx, session) = connected_with_session();
        let sent = Arc::new(AtomicUsize::new(0));
        let counter = sent.clone();
        // The writer keeps its session: dropping it would end the link
        // under the frames still on their way to the window.
        let writer = std::thread::spawn(move || {
            for n in 0..14u8 {
                session
                    .send(Pid::NoLayer3, Bytes::copy_from_slice(&[b'a' + n]))
                    .unwrap();
                counter.fetch_add(1, Ordering::SeqCst);
            }
            session
        });

        // Four go out (the window), one is taken and held because the
        // window refused it, eight wait in the session's channel.  The
        // fourteenth send blocks: that wait is the backpressure.
        settle(&mut lt, &sent, 13);
        std::thread::sleep(Duration::from_millis(200));
        lt.process_requests();
        assert_eq!(
            sent.load(Ordering::SeqCst),
            13,
            "the writer must be waiting"
        );
        assert_eq!(lt.held_for_transmit(), 1);
        assert_eq!(i_frame_info(&port_rx), b"abcd");

        // The peer acknowledges everything: the window opens, the held
        // frame and three more go out, and the writer runs on.  The
        // fourteenth send completes the moment the link takes one more
        // from the channel, so the link is served again once the
        // writer is done, to take the rest of what the window has
        // room for.
        frame_tx
            .send(Frame::response_s(
                test_id("NJ7P"),
                test_id("N7LEM"),
                SupervisoryKind::Rr,
                Seq::new(4, Modulus::Mod8).unwrap(),
                protocol::ax25::frame::Final::NotFinal,
            ))
            .unwrap();
        assert!(lt.process_one());
        settle(&mut lt, &sent, 14);
        let session = writer.join().unwrap();
        lt.process_requests();
        assert_eq!(sent.load(Ordering::SeqCst), 14);
        assert_eq!(i_frame_info(&port_rx), b"efgh");
        assert_eq!(lt.held_for_transmit(), 1);
        drop(session);
    }
}
