// SPDX-License-Identifier: ISC

//! The switch's worked examples: frames routed, links admitted, digipeated and torn down, over test ports.

use super::*;
use crate::subscribers::Told;

use crate::port;
use futures_util::FutureExt;
use std::num::NonZeroU8;
use std::time::Duration;
use urf::arngll::HamAddr;
use urf::arngll::testing::ham;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::ax25::{N2, T1};
use urf::packet::link::{Framing, Modulation};
use urf::station::testing::id;
use urf::station::wire::{NeighborOptions, Step};
use urf_protocol::ax25::ControlField;
use urf_protocol::ax25::Final;
use urf_protocol::ax25::Modulus;

impl LinkKey {
    pub(crate) fn between(port: port::Num, remote: &str, local: &str) -> Self {
        Self { port, remote: id(remote), local: id(local) }
    }
}

impl Handle {
    /// Create a new switch handle with the default link limit.
    pub(crate) fn new(
        ports: Arc<BTreeMap<port::Num, Arc<port::Mac>>>,
        node: station::Id,
    ) -> (Self, Receiver<Command>) {
        let (handle, commands) = Self::waiting(ports, node);
        handle.start_ports();
        (handle, commands)
    }

    pub(crate) fn waiting(
        ports: Arc<BTreeMap<port::Num, Arc<port::Mac>>>,
        node: station::Id,
    ) -> (Self, Receiver<Command>) {
        for mac in ports.values() {
            if mac.local_id().is_none() {
                mac.answer(port::Answers {
                    address: Some(node),
                    layer3: [(Owner::Netrom, node)].into(),
                    flexnet: None,
                    digipeat: mac.digipeat_ids(),
                    hamaddr: HamAddr::try_from_callsign(&node.to_string()).ok(),
                });
            }
        }
        Self::with_max_links(ports, crate::config::DEFAULT_MAX_LINKS)
    }

    pub(crate) fn with_no_ports() -> Self {
        let (handle, _) = Self::new(Arc::new(BTreeMap::new()), id("NJ7P"));
        handle
    }

    pub(crate) fn route_frame(&self, port_id: port::Num, raw: &[u8]) {
        self.route_frame_at(port_id, raw, None, std::time::Instant::now());
    }

    /// Insert a link entry into the routing table.
    pub(crate) fn insert_link(&self, key: LinkKey, entry: LinkEntry) {
        let mut table = self.shared.links.write();
        table.insert(key, Entry::Link(entry));
    }

    /// Remove a link entry from the routing table.
    pub(crate) fn remove_link(&self, key: &LinkKey) {
        let mut table = self.shared.links.write();
        table.remove_link(key);
    }

    /// Number of active links in the routing table.
    pub(crate) fn link_count(&self) -> usize {
        let table = self.shared.links.read();
        table.links().count()
    }

    /// Returns `true` if the link table is empty.
    pub(crate) fn has_no_links(&self) -> bool {
        self.link_count() == 0
    }
}

/// Shutdown joins each link thread as its LinkDown arrives and
/// gives up on the rest at the timeout, so a stuck thread cannot
/// hold the daemon.
#[test]
fn the_shutdown_drain_joins_what_reports_down_and_leaves_what_does_not() {
    let key = |n: u8| LinkKey::between(VHF, &format!("N7LEM-{n}"), "VK2DOT");
    let mut threads = LinkThreads::default();
    threads.0.insert(key(1), (port::name("vhf0"), std::thread::spawn(|| {})));
    threads.0.insert(key(2), (port::name("vhf0"), std::thread::spawn(|| {})));
    let (tx, rx) = crossbeam_channel::unbounded();
    tx.send(Command::LinkDown { key: key(1) }).unwrap();
    drop(tx);

    threads.drain(&rx);

    assert_eq!(threads.0.keys().copied().collect::<Vec<_>>(), vec![key(2)]);
}

/// A link table that runs nothing and remembers what management told
/// it: the links started, with the port each is on, and those taken
/// down.
#[derive(Default)]
struct Recorded {
    started: BTreeMap<LinkKey, port::Name>,
    running: Vec<Registered>,
    down: Vec<LinkKey>,
}

impl Links for Recorded {
    fn start(&mut self, born: Born, switch: Handle) {
        let port = switch.port_name(born.key.port).expect("a test port");
        self.started.insert(born.key, port);
        self.running.push(*born.registered);
    }

    fn down(&mut self, key: &LinkKey) {
        self.down.push(*key);
    }

    fn on(&self, ports: &[port::Name]) -> Vec<LinkKey> {
        self.started.iter().filter(|(_, port)| ports.contains(port)).map(|(key, _)| *key).collect()
    }
}

/// Management starts the links it is told of in whatever runs them,
/// takes down the ones that report down, and stops when told to shut
/// down.
#[test]
fn management_acts_on_each_command_through_the_links_it_is_given() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf", "uhf"]);
    let n7lem = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let vk2dot = LinkKey::between(UHF, "VK2DOT", "NJ7P");
    for key in [n7lem, vk2dot] {
        let (_frame_tx, frames) = crossbeam_channel::bounded(1);
        handle.request_new_link(inbound_born(&handle, key, frames, Served::Nobody));
    }
    let management = Management::new(handle);
    let mut links = Recorded::default();

    for command in mgmt_rx.try_iter() {
        assert!(management.manage(&mut links, command));
    }
    assert_eq!(
        links.started,
        BTreeMap::from([(n7lem, port::name("vhf")), (vk2dot, port::name("uhf"))])
    );

    assert!(management.manage(&mut links, Command::LinkDown { key: n7lem }));
    assert_eq!(links.down, vec![n7lem]);

    assert!(!management.manage(&mut links, Command::Shutdown));
}

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);

/// Helper: build a Handle with the given port names and a
/// management channel, returning the handle plus the mgmt receiver
/// and per-port receive channels.
fn test_handle(
    port_names: &[&str],
) -> (
    Handle,
    crossbeam_channel::Receiver<Command>,
    BTreeMap<port::Num, crossbeam_channel::Receiver<crate::port::Leaving>>,
) {
    let mut ports = BTreeMap::new();
    let mut port_rxs = BTreeMap::new();
    for (i, &name) in port_names.iter().enumerate() {
        let id = port::num(i as u16 + 1);
        let (tx, rx) = crossbeam_channel::unbounded();
        ports.insert(id, Arc::new(port::Mac::station_for_tests(name, "NJ7P", tx)));
        port_rxs.insert(id, rx);
    }
    let (handle, mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));
    (handle, mgmt_rx, port_rxs)
}

/// A known AX.25 UI frame, parsed to its addresses, for routing tests.
/// NJ7P <- N7LEM, UI command frame.
fn dummy_frame() -> urf::ax25::codec::Addressed {
    // Same raw bytes used in protocol crate classify tests.
    const RAW: [u8; 16] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E,
        0xF0,
    ];
    urf::ax25::codec::Addressed::parse(&RAW).unwrap()
}

#[test]
fn handle_starts_empty() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&[]);
    assert!(handle.has_no_links());
}

#[test]
fn a_clear_channel_wakes_each_link_on_the_port_once_and_takes_no_commands_place() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf", "uhf"]);
    let [first, second, elsewhere] = [(VHF, "N7LEM"), (VHF, "W1AW"), (UHF, "N7LEM")]
        .map(|(port, remote)| LinkKey::between(port, remote, "NJ7P"));
    let [on_vhf, also_vhf, on_uhf] = [first, second, elsewhere].map(|key| {
        let (entry, inbox) = LinkEntry::new();
        handle.insert_link(key, entry);
        inbox
    });

    handle.channel_clear(VHF);
    handle.channel_clear(VHF);
    handle.shared.disconnect_link(&first);

    let woken = [&on_vhf, &also_vhf, &on_uhf].map(|inbox| inbox.clear.try_iter().count());
    assert_eq!(woken, [1, 1, 0]);
    assert_eq!(on_vhf.control.try_iter().collect::<Vec<_>>(), [Control::Disconnect]);
}

#[test]
fn a_link_with_a_dama_poll_waiting_is_still_told_to_disconnect() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
    let [polled, waiting] = ["N7LEM", "W1AW"].map(|remote| LinkKey::between(VHF, remote, "NJ7P"));
    let (entry, inbox) = LinkEntry::new();
    handle.insert_link(waiting, entry);

    handle.polled(&polled);
    handle.polled(&polled);
    handle.shared.disconnect_link(&waiting);

    assert_eq!(inbox.control.try_iter().collect::<Vec<_>>(), [Control::Disconnect]);
    assert_eq!(inbox.polled.try_iter().count(), 1);
}

#[test]
fn handle_link_routing() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    // Unknown key returns None.
    assert!(handle.lookup_link(&key).is_none());

    // Insert a link entry.
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));

    // Lookup returns a cloned sender.
    let sender = handle.lookup_link(&key).expect("link should exist");

    // Send a frame through the cloned sender, verify arrival.
    let frame = dummy_frame();
    sender.send(frame).unwrap();
    let received = link_rx.recv().unwrap();
    assert_eq!(*received.dst_id(), id("NJ7P"));
    assert_eq!(*received.src_id(), id("N7LEM"));

    // Remove the link.
    handle.remove_link(&key);
    assert!(handle.lookup_link(&key).is_none());
    assert!(handle.has_no_links());
}

#[test]
fn handle_transmit_on_port() {
    let (handle, _mgmt_rx, port_rxs) = test_handle(&["vhf"]);
    let vhf_rx = &port_rxs[&VHF];

    // Transmit on a known port.
    let ui = Frame::ui(id("N7LEM"), id("NJ7P"), &[], urf_protocol::ax25::Pid::NoLayer3, b"test");
    handle.transmit_on_port(VHF, &ui, None);
    let received = vhf_rx.recv().unwrap();
    assert_eq!(received.frame, ui.encode());

    // Transmit on unknown port should not panic (just logs).
    handle.transmit_on_port(UHF, &ui, None);
}

#[test]
fn handle_mac_lookup() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
    let mac = handle.mac(VHF).expect("vhf mac should exist");
    assert_eq!(mac.name(), "vhf");
    assert_eq!(mac.local_id(), Some(id("NJ7P")));

    assert!(handle.mac(UHF).is_none());
}

// -- management thread --

fn test_link_params() -> LinkParams {
    use protocol::ax25::Version;
    use protocol::ax25::state::NegotiatedParams;
    use std::time::Duration;

    LinkParams {
        mode: None,
        params: NegotiatedParams::v2_0_defaults(),
        paclen: NonZeroU16::new(256).unwrap().into(),
        baud_rate: NonZeroU32::new(1200).unwrap(),
        kill_timeout: Some(Duration::from_secs(600)),
        frame_lifetime: None,
        dama_slave: None,
        version: Version::Auto,
        remembered: None,
        call_tries: None,
        window: None,
        least_receive_limit: 256,
        segment_unnegotiated: false,
    }
}

fn inbound_born(
    handle: &Handle,
    key: LinkKey,
    frames: crossbeam_channel::Receiver<urf::ax25::codec::Addressed>,
    served: Served,
) -> Born {
    Born {
        registered: Box::new(handle.registered(key)),
        key,
        inbox: Box::new(Inbox { frames, ..Inbox::silent() }),
        link_params: Box::new(test_link_params()),
        origin: Origin {
            route: Route::through(vec![]),
            opened: Opened::Inbound(Admitted::TextService),
        },
        served: Box::new(served),
    }
}

fn placeholder(
    handle: &Handle,
    key: LinkKey,
) -> (
    crossbeam_channel::Sender<urf::ax25::codec::Addressed>,
    crossbeam_channel::Receiver<urf::ax25::codec::Addressed>,
) {
    let (link_tx, link_rx) = crossbeam_channel::bounded(64);
    handle.insert_link(key, LinkEntry::fed_by(link_tx.clone()));
    (link_tx, link_rx)
}

fn queue_sabm(link_tx: &crossbeam_channel::Sender<urf::ax25::codec::Addressed>) {
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    link_tx.send(urf::ax25::codec::Addressed::parse(&sabm.encode()).unwrap()).unwrap();
}

#[test]
fn management_new_link_spawns_thread() {
    let (handle, mgmt_rx, port_rxs) = test_handle(&["vhf"]);
    let vhf_rx = &port_rxs[&VHF];

    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    // Create a placeholder link entry (as dispatch_to_link does).
    let (link_tx, link_rx) = placeholder(&handle, key);

    // Send a SABM into the link channel before the thread spawns.
    queue_sabm(&link_tx);

    // Run management in a background thread.
    let mgmt_handle = handle.clone();
    let mgmt_thread = std::thread::spawn(move || {
        run_management(&mgmt_rx, mgmt_handle);
    });

    // Request link creation via typed method.
    let (attachment, _session) = session::attach();
    handle.request_new_link(inbound_born(&handle, key, link_rx, Served::Session(attachment, None)));

    // The spawned link thread should process the SABM and emit UA
    // on the port channel.
    let response_bytes = vhf_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("expected UA on port channel from spawned link thread");
    let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
    assert!(
        matches!(
            response.control(),
            urf_protocol::ax25::ControlField::U {
                kind: urf_protocol::ax25::UnnumberedKind::Ua,
                ..
            }
        ),
        "expected UA response, got {:?}",
        response.control()
    );

    // Shut down: remove the link entry (drops the channel sender
    // clone in the switch table), drop our link_tx, tell management
    // to release its internal sender, then drop our handle.
    // Once all frame senders are gone the link thread's frame_rx
    // disconnects, causing it to exit and send LinkDown.
    handle.remove_link(&key);
    drop(link_tx);
    handle.shutdown();
    drop(handle);
    drop(port_rxs);
    mgmt_thread.join().expect("management thread should exit cleanly");
}

// -- typed methods on Handle --

#[test]
fn handle_request_new_link_sends_command() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let (_link_tx, link_rx) = crossbeam_channel::bounded(64);

    let (attachment, _session) = session::attach();
    handle.request_new_link(inbound_born(&handle, key, link_rx, Served::Session(attachment, None)));

    let cmd = mgmt_rx.try_recv().expect("expected NewLink on mgmt channel");
    assert!(
        matches!(
            cmd,
            Command::NewLink(Born { key: k, .. })
            if k == key
        ),
        "expected NewLink with correct key, got {cmd:?}"
    );
}

#[test]
fn handle_link_down_sends_command() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    handle.link_down(key);

    let cmd = mgmt_rx.try_recv().expect("expected LinkDown on mgmt channel");
    assert!(
        matches!(cmd, Command::LinkDown { key: k } if k == key),
        "expected LinkDown with correct key, got {cmd:?}"
    );
}

#[test]
fn handle_shutdown_sends_command() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);

    handle.shutdown();

    let cmd = mgmt_rx.try_recv().expect("expected Shutdown on mgmt channel");
    assert!(matches!(cmd, Command::Shutdown), "expected Shutdown, got {cmd:?}");
}

#[test]
fn link_down_removes_the_entry() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

    // Grab the link table Arc for post-join verification, without
    // keeping a Handle (and its mgmt sender) alive.
    let links = Arc::clone(&handle.shared.links);

    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    // Pre-insert a link entry so there is something to remove.
    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));
    assert!(links.read().link(&key).is_some());

    // Run management in a background thread.
    let mgmt_handle = handle.clone();
    let mgmt_thread = std::thread::spawn(move || {
        run_management(&mgmt_rx, mgmt_handle);
    });

    // Send LinkDown then Shutdown via typed methods.
    handle.link_down(key);
    handle.shutdown();
    drop(handle);
    mgmt_thread.join().expect("management thread should exit cleanly");

    // The link entry should have been removed.
    let table = links.read();
    assert!(table.link(&key).is_none(), "link entry should be removed after LinkDown");
    assert!(table.is_empty());
}

// -- link count limit --

#[test]
fn dispatch_rejects_at_max_links() {
    // With max_links=1, the first link should succeed and the
    // second should be rejected.
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(VHF, Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx)));
    let (handle, _mgmt_rx) = Handle::with_max_links(Arc::new(ports), 1);
    handle.start_ports();
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );

    // First SABM: should create a link.
    let sabm1 = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm1.encode());
    let _session = calls.accept_held();
    assert_eq!(handle.link_count(), 1, "first link should be created");

    // Second SABM from a different source: should be rejected.
    let sabm2 = Frame::command_u(
        id("NJ7P"),
        id("VK3XX"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm2.encode());
    assert_eq!(handle.link_count(), 1, "second link should be rejected at max");
}

#[test]
fn dispatch_max_links_zero_rejects_all() {
    // max_links=0 is valid: digipeat-only node, no connected-mode links.
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(VHF, Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx)));
    let (handle, _mgmt_rx) = Handle::with_max_links(Arc::new(ports), 0);
    handle.start_ports();

    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());
    assert_eq!(handle.link_count(), 0, "max_links=0 should reject all connections");
}

#[test]
fn link_teardown_frees_count_for_new_links() {
    // After a link is torn down, the count should decrease and
    // a new link should be accepted.
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));
    assert_eq!(handle.link_count(), 1);

    handle.remove_link(&key);
    assert_eq!(handle.link_count(), 0, "count should decrease after removal");

    // New link at the same key should succeed.
    let (link_tx2, _link_rx2) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx2));
    assert_eq!(handle.link_count(), 1);
}

// -- shutdown --

#[test]
fn shutdown_with_no_active_links_completes() {
    // Shutdown when no links are active should complete immediately.
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

    let mgmt_handle = handle.clone();
    let mgmt_thread = std::thread::spawn(move || {
        run_management(&mgmt_rx, mgmt_handle);
    });

    handle.shutdown();
    drop(handle);
    mgmt_thread.join().expect("management should exit cleanly with no links");
}

#[test]
fn shutdown_with_active_link_completes() {
    // Regression test: shutdown deadlocks when link
    // table entries are not cleared — link threads can't exit because
    // their frame_rx senders live in the uncleaned table.
    let (handle, mgmt_rx, port_rxs) = test_handle(&["vhf"]);
    let vhf_rx = &port_rxs[&VHF];

    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    // Create a placeholder link entry (as dispatch_to_link does).
    let (link_tx, link_rx) = placeholder(&handle, key);

    // Send a SABM so the link thread has something to process.
    queue_sabm(&link_tx);

    // Run management in a background thread.
    let links = Arc::clone(&handle.shared.links);
    let mgmt_handle = handle.clone();
    let mgmt_thread = std::thread::spawn(move || {
        run_management(&mgmt_rx, mgmt_handle);
    });

    // Request link creation — spawns a real link thread.
    let (attachment, _session) = session::attach();
    handle.request_new_link(inbound_born(&handle, key, link_rx, Served::Session(attachment, None)));

    // Wait for the link thread to respond with UA.
    let _ua =
        vhf_rx.recv_timeout(Duration::from_secs(5)).expect("expected UA from spawned link thread");

    // Now shut down WITHOUT manually removing the link entry or
    // dropping link_tx.  Before the fix, this would deadlock because
    // the link table kept frame_rx senders alive.
    handle.shutdown();
    drop(link_tx);
    drop(handle);
    drop(port_rxs);

    // Management thread must join within a bounded time.
    // If the deadlock is present, this will hang forever.
    let join_result = std::thread::spawn(move || mgmt_thread.join()).join();
    match join_result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => panic!("management thread panicked: {e:?}"),
        Err(_) => panic!("timed out waiting for management shutdown — deadlock?"),
    }

    // Link table should be empty.
    let table = links.read();
    assert!(table.is_empty(), "link table should be cleared on shutdown");
}

// -- poison resilience --

#[test]
fn handle_survives_poisoned_link_table() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    // Poison the RwLock by panicking while holding a write guard.
    let links = Arc::clone(&handle.shared.links);
    let _ = std::thread::spawn(move || {
        let _guard = links.write();
        panic!("poisoning the lock");
    })
    .join();

    // All operations should still work — poison cleared, not cascaded.
    assert!(handle.lookup_link(&key).is_none());
    assert!(handle.has_no_links());

    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));
    assert!(handle.lookup_link(&key).is_some());
    handle.remove_link(&key);
    assert!(handle.has_no_links());
}

// -- registered --

#[test]
fn a_link_that_panics_leaves_the_link_table() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));

    let registered = handle.registered(key);
    let panicked = std::thread::spawn(move || {
        let _registered = registered;
        panic!("simulated link thread panic");
    });
    panicked.join().expect_err("the thread panicked");

    assert!(handle.lookup_link(&key).is_none());
    let cmd = mgmt_rx.try_recv().expect("expected LinkDown after panic");
    assert!(
        matches!(cmd, Command::LinkDown { key: k } if k == key),
        "expected LinkDown with correct key after panic, got {cmd:?}"
    );
}

// -- route_frame --

/// Build a Mac with digipeat aliases for routing tests.
fn test_mac_with_digipeat(
    name: &str,
    local: &str,
    aliases: &[&str],
    tx: crossbeam_channel::Sender<crate::port::Leaving>,
) -> Arc<port::Mac> {
    Arc::new(
        port::Mac::for_tests(name, id(local), tx)
            .with_hamaddrs(&[HamAddr::try_from_callsign(local).unwrap()])
            .with_digipeat(aliases.iter().map(|a| id(a)).collect()),
    )
}

fn test_handle_with_digipeat(
    local: &str,
    aliases: &[&str],
) -> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(VHF, test_mac_with_digipeat("vhf", local, aliases, port_tx));
    let (handle, mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));
    (handle, mgmt_rx, port_rx)
}

/// A handle for `local` whose operator has said to speak v2.0
/// only to `peer`.
fn test_handle_speaking_v20_to(
    local: &str,
    peer: &str,
) -> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mut overrides = BTreeMap::new();
    overrides.insert(id(peer), protocol::ax25::Version::V20);
    let mac = Arc::new(
        port::Mac::for_tests("vhf", id(local), port_tx)
            .with_hamaddrs(&[HamAddr::try_from_callsign(local).unwrap()])
            .with_peer_versions(overrides),
    );
    let mut ports = BTreeMap::new();
    ports.insert(VHF, mac);
    let (handle, mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));
    (handle, mgmt_rx, port_rx)
}

#[test]
fn route_frame_ax25_for_us_creates_link() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );

    // SABM from N7LEM to NJ7P — should create a link.
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    let raw = sabm.encode();
    handle.route_frame(VHF, &raw);
    let _session = calls.accept_held();

    // A link entry should exist.
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");
    assert!(handle.lookup_link(&key).is_some(), "link should be created for frame addressed to us");

    // A NewLink command should have been sent.
    let cmd = mgmt_rx.try_recv().expect("expected NewLink command");
    assert!(matches!(cmd, Command::NewLink(Born { .. })));
}

#[test]
fn route_frame_ax25_not_for_us_ignored() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);

    // Frame addressed to someone else.
    let frame = Frame::command_u(
        id("OTHER"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    let raw = frame.encode();
    handle.route_frame(VHF, &raw);

    assert!(handle.has_no_links(), "no link for frame not addressed to us");
    assert!(port_rx.try_recv().is_err(), "no transmit for non-digipeatable frame");
}

#[test]
fn route_frame_ax25_digipeat_retransmits() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

    // Frame from N7LEM to VK3XX via RELAY (unrepeated).
    let frame = Frame::command_u(
        id("VK3XX"),
        id("N7LEM"),
        Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
        urf_protocol::ax25::Poll::NoPoll,
    )
    .with_digipeaters(&[id("RELAY")]);
    let raw = frame.encode();
    handle.route_frame(VHF, &raw);

    // Should retransmit with H-bit set.
    let transmitted = port_rx.try_recv().expect("expected digipeated retransmit");
    let retx = Frame::parse(&transmitted).unwrap();
    assert!(retx.path_complete(), "H-bit should be set on RELAY");
    // Not for us, so no link created.
    assert!(handle.has_no_links());
}

#[test]
fn a_frame_repeated_as_an_address_two_ports_share_leaves_by_the_port_that_heard_it() {
    let (vhf_tx, vhf_rx) = crossbeam_channel::unbounded();
    let (inet_tx, inet_rx) = crossbeam_channel::unbounded();
    let inet = port::num(2);
    let mut ports = BTreeMap::new();
    ports.insert(VHF, test_mac_with_digipeat("vhf", "NJ7P", &[], vhf_tx));
    ports.insert(inet, test_mac_with_digipeat("inet", "NJ7P", &[], inet_tx));
    let (handle, _mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));

    let frame = Frame::command_u(
        id("VK3XX"),
        id("N7LEM"),
        Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
        urf_protocol::ax25::Poll::NoPoll,
    )
    .with_digipeaters(&[id("NJ7P")]);
    handle.route_frame(inet, &frame.encode());

    assert!(vhf_rx.try_recv().is_err(), "not out the radio, which did not hear it");
    let out = inet_rx.try_recv().expect("repeated on the port that heard it");
    let retx = Frame::parse(&out).unwrap();
    assert!(retx.path_complete(), "and marked repeated");
    assert_eq!(retx.dst_id(), &id("VK3XX"));
}

#[test]
fn a_digipeated_v22_frame_goes_out_byte_for_byte_with_only_the_h_bit_set() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

    // A mod-128 I-frame from N7LEM to VK3XX via RELAY: its control
    // field is two bytes, which is nothing to a digipeater, whose
    // business ends at the addresses.
    let frame = Frame::command_i(
        id("VK3XX"),
        id("N7LEM"),
        urf_protocol::ax25::Seq::new(5, Modulus::Mod128).unwrap(),
        urf_protocol::ax25::Seq::new(3, Modulus::Mod128).unwrap(),
        urf_protocol::ax25::Poll::NoPoll,
        urf_protocol::ax25::Pid::NoLayer3,
        Bytes::from_static(b"payload"),
    )
    .with_digipeaters(&[id("RELAY")]);
    let raw = frame.encode();
    handle.route_frame(VHF, &raw);

    let transmitted = port_rx.try_recv().expect("expected digipeated retransmit");
    let mut expected = raw.to_vec();
    // The H bit is bit 7 of the SSID byte of the third address.
    expected[20] |= 0x80;
    assert_eq!(
        transmitted.as_ref(),
        &expected[..],
        "everything after the addresses goes out as it came"
    );
    assert!(handle.has_no_links());
}

#[test]
fn a_node_that_does_netrom_answers_a_sabm_to_its_own_callsign_from_a_neighbor_with_no_listener() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let (tap, _router) = crossbeam_channel::bounded(1);
    let handle = handle.with_taps(Taps([(Owner::Netrom, tap.into())].into()));
    handle.neighbors_are(Owner::Netrom, BTreeSet::from([Via { id: id("N7LEM"), port: VHF }]));
    let sabm = |dialled: &str| {
        Frame::command_u(
            id(dialled),
            id("N7LEM"),
            urf::ax25::codec::Unnumbered::Sabm,
            urf_protocol::ax25::Poll::Poll,
        )
    };
    // The port's own callsign: a link is built for whatever the
    // neighbor will say on it.
    handle.route_frame(VHF, &sabm("NJ7P").encode());
    assert!(port_rx.try_recv().is_err(), "no DM");
    assert!(
        matches!(mgmt_rx.try_recv(), Ok(Command::NewLink(Born { .. }))),
        "a link thread is asked for"
    );
    // An alias the port digipeats as is not the node: refused as
    // before when nobody listens for it.
    handle.route_frame(VHF, &sabm("RELAY").encode());
    let raw = port_rx.try_recv().expect("a DM refusing the call");
    assert!(matches!(
        Frame::parse(&raw).unwrap().control(),
        ControlField::U { kind: UnnumberedKind::Dm, .. }
    ));
}

#[test]
fn a_sabm_to_the_node_from_a_station_that_is_no_neighbor_with_no_listener_is_refused() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (netrom, _router) = crossbeam_channel::bounded(1);
    let (rose, _rose) = crossbeam_channel::bounded(1);
    let handle =
        handle.with_taps(Taps([(Owner::Netrom, netrom.into()), (Owner::Rose, rose.into())].into()));
    handle.neighbors_are(Owner::Netrom, BTreeSet::from([Via { id: id("N7LEM"), port: VHF }]));
    handle.neighbors_are(Owner::Rose, BTreeSet::from([Via { id: id("KZ2X"), port: VHF }]));

    let sabm = Frame::command_u(
        id("NJ7P"),
        id("W1AW"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());

    let raw = port_rx.try_recv().expect("a DM refusing the call");
    assert_eq!(
        Frame::parse(&raw).expect("valid AX.25 frame"),
        Frame::response_u(id("W1AW"), id("NJ7P"), Unnumbered::Dm, Final::Final)
    );
    assert_eq!(handle.link_count(), 0);
    assert!(mgmt_rx.try_recv().is_err());
}

#[test]
fn a_sabm_to_the_node_from_a_rose_neighbor_is_the_network_layers() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (rose, _rose) = crossbeam_channel::bounded(1);
    let handle = handle.with_taps(Taps([(Owner::Rose, rose.into())].into()));
    handle.neighbors_are(Owner::Rose, BTreeSet::from([Via { id: id("KZ2X"), port: VHF }]));

    let sabm = Frame::command_u(
        id("NJ7P"),
        id("KZ2X"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());

    assert!(port_rx.try_recv().is_err());
    match mgmt_rx.try_recv().expect("a NewLink") {
        Command::NewLink(Born {
            origin: Origin { opened: Opened::Inbound(admitted), .. }, ..
        }) => {
            assert_eq!(admitted, Admitted::NetworkLayer);
        }
        other => panic!("expected an inbound NewLink, got {other:?}"),
    }
}

#[test]
fn a_call_to_a_callsign_nobody_serves_is_refused() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    // No listener registered.

    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());

    // DM tells the caller to stop trying, rather than leaving it to
    // resend SABM until its own retry count runs out.
    let raw = port_rx.try_recv().expect("a DM refusing the call");
    assert_eq!(
        Frame::parse(&raw).expect("valid AX.25 frame"),
        Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final)
    );
    assert_eq!(handle.link_count(), 0, "a refused call builds no link");
    assert!(mgmt_rx.try_recv().is_err(), "and asks for no link thread");
}

#[test]
fn a_call_to_an_address_nobody_listens_on_yet_is_dropped_and_answered_when_sent_again() {
    let (handle, mgmt_rx, port_rx) = test_handle_speaking_v20_to("NJ7P", "N7LEM");
    let bound = handle.listeners().bind(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
        crate::listener::Takes::Rest,
    );
    let call = |kind| {
        Frame::command_u(id("NJ7P"), id("N7LEM"), kind, urf_protocol::ax25::Poll::Poll).encode()
    };
    handle.route_frame(VHF, &call(Unnumbered::Sabm));
    handle.route_frame(VHF, &call(Unnumbered::Sabme));
    assert!(port_rx.try_recv().is_err(), "nothing is sent in reply");
    assert_eq!(handle.link_count(), 0);
    assert!(mgmt_rx.try_recv().is_err());

    let calls = handle.listeners().listen(bound).expect("nobody listens on it yet");
    handle.route_frame(VHF, &call(Unnumbered::Sabm));
    let _session = calls.accept_held();
    assert_eq!(handle.link_count(), 1);
}

#[test]
fn a_caller_asking_for_v22_of_a_v20_only_station_is_refused_before_anyone_is_offered_it() {
    let (handle, mgmt_rx, port_rx) = test_handle_speaking_v20_to("NJ7P", "N7LEM");
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );

    // The operator has said to speak v2.0 only to N7LEM.
    let sabme = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        Unnumbered::Sabme,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabme.encode());

    // The caller's own DM handling falls back to SABM.  Nothing
    // else may happen: no listener hears of a call that was never
    // going to be connected, and no link thread is built for it.
    let raw = port_rx.try_recv().expect("a DM refusing the SABME");
    let reply = Frame::parse(&raw).expect("valid AX.25 frame");
    assert_eq!(
        reply.control(),
        ControlField::U {
            kind: UnnumberedKind::Dm,
            poll_final: urf_protocol::ax25::PollFinal::Final(Final::Final),
        }
    );
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert_eq!(handle.link_count(), 0, "a refused call builds no link");
    assert!(mgmt_rx.try_recv().is_err(), "and asks for no link thread");
    assert!(calls.try_take().is_none(), "the listener is not offered a call that has been refused");
}

#[test]
fn a_disc_for_a_link_that_does_not_exist_gets_dm_and_builds_nothing() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_listener, _calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );

    // A DISC for a link that has already gone.  The disconnected
    // state answers it, DM with F copied from P; no machine is
    // built to sit in Disconnected until the kill timer noticed.
    let disc = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Disc,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &disc.encode());

    assert_eq!(handle.link_count(), 0);
    assert!(mgmt_rx.try_recv().is_err(), "no link thread for a stray frame");
    let raw = port_rx.try_recv().expect("the DM the disconnected state answers with");
    assert_eq!(
        Frame::parse(&raw).expect("valid AX.25 frame"),
        Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final)
    );
    assert!(port_rx.try_recv().is_err(), "and nothing else");
}

#[test]
fn a_disc_without_p_for_a_link_that_does_not_exist_gets_dm_without_f() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let disc = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Disc,
        urf_protocol::ax25::Poll::NoPoll,
    );
    handle.route_frame(VHF, &disc.encode());

    let raw = port_rx.try_recv().expect("the DM the disconnected state answers with");
    assert_eq!(
        Frame::parse(&raw).expect("valid AX.25 frame"),
        Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::NotFinal)
    );
    assert!(port_rx.try_recv().is_err(), "and nothing else");
}

#[test]
fn a_call_nobody_serves_is_refused_with_f_copied_from_p() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    // Nobody is listening for NJ7P.
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::NoPoll,
    );
    handle.route_frame(VHF, &sabm.encode());

    let raw = port_rx.try_recv().expect("a DM refusing the call");
    assert_eq!(
        Frame::parse(&raw).expect("valid AX.25 frame"),
        Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::NotFinal)
    );
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert_eq!(handle.link_count(), 0, "a refused call builds no link");
    assert!(mgmt_rx.try_recv().is_err(), "and asks for no link thread");
}

fn packets_to_nj7p(handle: &Handle) -> crate::listener::Arrivals {
    let name = crate::listener::Address::Station(id("NJ7P"));
    let every = crate::listener::Ports::Every;
    handle.listeners().open(crate::listener::Kind::Ax25, name, every).1
}

fn beacon_from_n7lem(poll: urf_protocol::ax25::Poll) -> Bytes {
    let ui = Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3);
    Frame::command_u(id("NJ7P"), id("N7LEM"), ui, poll)
        .with_info(Bytes::from_static(b"beacon"))
        .encode()
}

#[test]
fn a_polled_ui_frame_from_a_station_with_a_link_is_the_links_to_answer_and_delivered_once() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let packets = packets_to_nj7p(&handle);
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(LinkKey::between(VHF, "N7LEM", "NJ7P"), LinkEntry::fed_by(link_tx));

    let ui = beacon_from_n7lem(urf_protocol::ax25::Poll::Poll);
    handle.route_frame(VHF, &ui);

    let to_link: Vec<Bytes> = link_rx.try_iter().map(|frame| frame.encode()).collect();
    assert_eq!(to_link, [ui]);
    assert!(port_rx.try_recv().is_err(), "the answer is the link's");
    let packet = packets.try_packet().expect("the listener's packet");
    assert_eq!((packet.source, packet.info), (id("N7LEM"), Bytes::from_static(b"beacon")));
    assert!(packets.try_packet().is_none(), "delivered once");
    assert!(mgmt_rx.try_recv().is_err());
}

#[test]
fn a_ui_frame_with_no_poll_from_a_station_with_a_link_asks_nothing_of_the_link() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let packets = packets_to_nj7p(&handle);
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(LinkKey::between(VHF, "N7LEM", "NJ7P"), LinkEntry::fed_by(link_tx));

    handle.route_frame(VHF, &beacon_from_n7lem(urf_protocol::ax25::Poll::NoPoll));

    assert!(link_rx.try_recv().is_err());
    assert!(port_rx.try_recv().is_err());
    let packet = packets.try_packet().expect("the listener's packet");
    assert_eq!(packet.info, Bytes::from_static(b"beacon"));
}

#[test]
fn a_polled_ui_frame_from_a_station_with_no_link_draws_dm_builds_none_and_is_delivered_once() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let packets = packets_to_nj7p(&handle);

    handle.route_frame(VHF, &beacon_from_n7lem(urf_protocol::ax25::Poll::Poll));

    let sent = port_rx.try_recv().expect("the DM answering the poll");
    let dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final);
    assert_eq!(Frame::parse(&sent).unwrap(), dm);
    assert!(port_rx.try_recv().is_err());
    assert_eq!(handle.link_count(), 0);
    assert!(mgmt_rx.try_recv().is_err());
    let packet = packets.try_packet().expect("the listener's packet");
    assert_eq!(packet.info, Bytes::from_static(b"beacon"));
    assert!(packets.try_packet().is_none(), "delivered once");
}

fn listening(
    handle: &Handle,
    kind: crate::listener::Kind,
    ports: crate::listener::Ports,
) -> crate::listener::Arrivals {
    let name = crate::listener::Address::Station(id("NJ7P-7"));
    handle.listeners().open(kind, name, ports).1
}

fn from_n7lem(kind: Unnumbered) -> Bytes {
    Frame::command_u(id("NJ7P-7"), id("N7LEM"), kind, urf_protocol::ax25::Poll::Poll).encode()
}

fn dm_to_n7lem() -> Frame {
    Frame::response_u(id("N7LEM"), id("NJ7P-7"), Unnumbered::Dm, Final::Final)
}

#[test]
fn a_call_to_a_name_bound_on_another_port_draws_nothing() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let elsewhere = crate::listener::Ports::named([port::num(9)]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, elsewhere);
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    assert!(port_rx.try_recv().is_err());
    assert!(calls.try_take().is_none());
    assert!(mgmt_rx.try_recv().is_err());
}

#[test]
fn a_call_to_a_name_bound_in_another_protocol_is_ignored() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let every = crate::listener::Ports::Every;
    let calls = listening(&handle, crate::listener::Kind::Netrom, every);
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    assert!(port_rx.try_recv().is_err());
    assert!(calls.try_take().is_none());
    assert!(mgmt_rx.try_recv().is_err());
}

#[test]
fn a_call_held_carries_the_path_back_and_the_version_asked_for() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    let mut sabme = Frame::command_u(
        id("NJ7P-7"),
        id("N7LEM"),
        Unnumbered::Sabme,
        urf_protocol::ax25::Poll::Poll,
    );
    sabme.along(&[(id("W7AAA"), true), (id("W7BBB"), true)]);
    handle.route_frame(VHF, &sabme.encode());
    let Some(crate::listener::Incoming::Held { via, modulus, .. }) = calls.try_take() else {
        panic!("the call is offered held");
    };
    assert_eq!(via, [id("W7BBB"), id("W7AAA")]);
    assert_eq!(modulus, Modulus::Mod128);
}

fn from_n7lem_through_two_digipeaters(kind: Unnumbered) -> Bytes {
    command_along(kind, "N7LEM", "NJ7P-7", &[("W7AAA", true), ("W7BBB", true)]).encode()
}

fn dm_to_n7lem_through_two_digipeaters() -> Frame {
    let mut dm = dm_to_n7lem();
    dm.along(&marked(&[("W7BBB", false), ("W7AAA", false)]));
    dm
}

#[test]
fn a_held_call_through_digipeaters_that_is_dropped_is_refused_back_along_them() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.route_frame(VHF, &from_n7lem_through_two_digipeaters(Unnumbered::Sabm));
    let Some(crate::listener::Incoming::Held { held, .. }) = calls.try_take() else {
        panic!("the call is offered held");
    };

    drop(held);
    let dm = Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap();
    assert_eq!(dm, dm_to_n7lem_through_two_digipeaters());
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn a_held_call_through_digipeaters_with_no_room_for_a_link_is_refused_back_along_them() {
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(VHF, Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx)));
    let (handle, mgmt_rx) = Handle::with_max_links(Arc::new(ports), 1);
    handle.start_ports();
    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(LinkKey::between(VHF, "W1AW", "NJ7P"), LinkEntry::fed_by(link_tx));
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.route_frame(VHF, &from_n7lem_through_two_digipeaters(Unnumbered::Sabm));
    let Some(crate::listener::Incoming::Held { held, .. }) = calls.try_take() else {
        panic!("the call is offered held");
    };

    assert!(held.answer().try_recv().ok().flatten().is_none(), "no room to answer");
    let dm = Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap();
    assert_eq!(dm, dm_to_n7lem_through_two_digipeaters());
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn a_frame_through_a_digipeater_that_no_link_takes_is_answered_back_along_it() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let disc = command_along(Unnumbered::Disc, "N7LEM", "NJ7P", &[("W7AAA", true)]);
    handle.route_frame(VHF, &disc.encode());

    let mut dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final);
    dm.along(&marked(&[("W7AAA", false)]));
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap(), dm);
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

fn test_from_n7lem(info: &'static [u8]) -> Bytes {
    Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Test, urf_protocol::ax25::Poll::Poll)
        .with_info(Bytes::from_static(info))
        .encode()
}

fn test_response_to_n7lem(info: &'static [u8]) -> Frame {
    Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Test, Final::Final)
        .with_info(Bytes::from_static(info))
}

#[test]
fn a_test_command_from_a_station_with_no_link_is_answered_with_its_information() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    handle.route_frame(VHF, &test_from_n7lem(b"loop"));

    let answer = Frame::parse(&port_rx.try_recv().expect("the TEST response")).unwrap();
    assert_eq!(answer, test_response_to_n7lem(b"loop"));
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn a_test_command_from_a_station_with_a_link_is_answered_and_the_link_never_sees_it() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(LinkKey::between(VHF, "N7LEM", "NJ7P"), LinkEntry::fed_by(link_tx));
    handle.route_frame(VHF, &test_from_n7lem(b"loop"));

    let answer = Frame::parse(&port_rx.try_recv().expect("the TEST response")).unwrap();
    assert_eq!(answer, test_response_to_n7lem(b"loop"));
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(link_rx.try_recv().is_err());
}

#[test]
fn a_test_response_from_a_station_with_a_link_goes_no_further() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(LinkKey::between(VHF, "N7LEM", "NJ7P"), LinkEntry::fed_by(link_tx));
    let response = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Test, Final::Final);
    handle.route_frame(VHF, &response.encode());

    assert!(port_rx.try_recv().is_err());
    assert!(link_rx.try_recv().is_err());
}

#[test]
fn a_test_response_from_a_station_with_no_link_is_not_answered() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let response = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Test, Final::Final);
    handle.route_frame(VHF, &response.encode());

    assert!(port_rx.try_recv().is_err());
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn the_answer_to_a_test_goes_to_the_test_and_leaves_the_link_with_the_station_alone() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (link_tx, link_rx) = crossbeam_channel::unbounded();
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
    handle.insert_link(key, LinkEntry::fed_by(link_tx));
    let mut awaiting = handle.answers().expect(key, crate::answers::Question::Test).unwrap();
    let response = Frame::response_u(id("NJ7P"), id("N7LEM"), Unnumbered::Test, Final::Final)
        .with_info(Bytes::from_static(b"loop"));
    handle.route_frame(VHF, &response.encode());

    let answer = awaiting.answer().now_or_never().flatten().expect("the answer");
    assert_eq!(answer.frame, response);
    assert!(port_rx.try_recv().is_err());
    assert!(link_rx.try_recv().is_err());
    assert_eq!(handle.link_count(), 1);
}

#[test]
fn a_call_that_rings_ends_a_query_of_its_caller() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let _calls = listening_at(&handle, "NJ7P");
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let mut awaiting = handle.expect_xid(key).unwrap();
    let sabm = command_along(Unnumbered::Sabm, "N7LEM", "NJ7P", &[]);
    handle.route_frame(VHF, &sabm.encode());

    assert!(handle.is_held(&key));
    assert!(awaiting.answer().now_or_never().expect("the query is over").is_none());
    drop(awaiting);
    assert_eq!(handle.expect_xid(key).err(), Some(NotAsked::Linked));
}

const N7LEM_THROUGH_OUR_RELAY: &[(&str, bool)] = &[("W7AAA", true), ("RELAY", false)];

fn dm_back_through_our_relay() -> Frame {
    let mut dm = Frame::response_u(id("N7LEM"), id("NJ7P"), Unnumbered::Dm, Final::Final);
    dm.along(&marked(&[("RELAY", true), ("W7AAA", false)]));
    dm
}

#[test]
fn a_frame_through_our_own_digipeat_address_that_no_link_takes_is_answered_as_repeated_by_it() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let disc = command_along(Unnumbered::Disc, "N7LEM", "NJ7P", N7LEM_THROUGH_OUR_RELAY);
    handle.route_frame(VHF, &disc.encode());

    let answer = Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap();
    assert_eq!(answer, dm_back_through_our_relay());
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn a_held_call_through_our_own_digipeat_address_is_refused_as_repeated_by_it() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let calls = listening_at(&handle, "NJ7P");
    let sabm = command_along(Unnumbered::Sabm, "N7LEM", "NJ7P", N7LEM_THROUGH_OUR_RELAY);
    handle.route_frame(VHF, &sabm.encode());
    let Some(crate::listener::Incoming::Held { via, held, .. }) = calls.try_take() else {
        panic!("the call is offered held");
    };
    assert_eq!(via, vec![id("W7AAA")]);
    drop(held);

    let answer = Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap();
    assert_eq!(answer, dm_back_through_our_relay());
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn the_link_of_a_call_through_our_own_digipeat_address_sends_as_repeated_by_it() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let calls = listening_at(&handle, "NJ7P");
    let sabm = command_along(Unnumbered::Sabm, "N7LEM", "NJ7P", N7LEM_THROUGH_OUR_RELAY);
    handle.route_frame(VHF, &sabm.encode());
    let _session = calls.accept_held();

    let route = Route::along(vec![id("RELAY")], vec![id("W7AAA")]);
    assert_eq!(born(&mgmt_rx).origin.route, route);
}

#[tokio::test]
async fn a_caller_that_disconnects_while_held_abandons_the_call_and_may_call_again() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    let Some(crate::listener::Incoming::Held { held: mut first, .. }) = calls.try_take() else {
        panic!("the call is offered held");
    };
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Disc));
    assert_eq!(first.abandoned().await, crate::session::Closed::Normal);
    assert_eq!(Frame::parse(&port_rx.try_recv().unwrap()).unwrap(), dm_to_n7lem());

    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    let Some(crate::listener::Incoming::Held { held: second, .. }) = calls.try_take() else {
        panic!("the second call is offered held");
    };
    drop(first);
    assert!(port_rx.try_recv().is_err(), "the abandoned call is answered once");
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    assert!(calls.try_take().is_none(), "the second call is still held");
    drop(second);
    assert_eq!(Frame::parse(&port_rx.try_recv().unwrap()).unwrap(), dm_to_n7lem());
}

#[test]
fn calling_out_builds_a_link_that_places_the_call() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");

    let session = handle
        .dial(key, Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("a session for the call");
    assert_eq!(handle.link_count(), 1);

    match mgmt_rx.try_recv().expect("a NewLink for the outbound call") {
        Command::NewLink(Born { origin, key, .. }) => {
            assert_eq!(
                origin,
                Origin { route: Route::through(vec![]), opened: Opened::Outbound },
                "we are placing this call"
            );
            assert_eq!(key, LinkKey::between(VHF, "W1AW", "NJ7P"));
        }
        other => panic!("expected NewLink, got {other:?}"),
    }
    drop(session);
}

#[test]
fn a_call_to_an_alias_is_keyed_and_offered_as_the_alias() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("RELAY")),
        crate::listener::Ports::Every,
    );

    // N7LEM calls RELAY, an alias of the port whose callsign is NJ7P.
    let sabm = Frame::command_u(
        id("RELAY"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());
    let _session = calls.accept_held();

    // The link is RELAY's: it answers as RELAY, and it is the
    // listener for RELAY that its first text frame will be offered
    // to; nothing is offered at SABM.
    match mgmt_rx.try_recv().expect("a NewLink for the call") {
        Command::NewLink(Born { key, served, .. }) => {
            assert_eq!(key, LinkKey::between(VHF, "N7LEM", "RELAY"));
            assert!(
                matches!(*served, Served::Called(..)),
                "the call is the session that accepted it"
            );
        }
        other => panic!("expected NewLink, got {other:?}"),
    }
    assert!(calls.try_take().is_none(), "the call is offered once");
}

#[test]
fn the_router_rides_the_link_there_is_to_a_station() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let local = handle.identity(id("NJ7P"), VHF).unwrap();

    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let first = handle
        .dial(key, Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("the first call");
    let link = born(&mgmt_rx);
    let _router = handle.place_trying(id("W1AW"), local, None, by_the_router).expect("attached");
    assert!(mgmt_rx.try_recv().is_err(), "one link per pair of stations");
    assert_eq!(handle.link_count(), 1);
    assert!(matches!(link.inbox.attach.try_recv(), Ok(Served::Layer3(Owner::Netrom, _))));
    drop(first);
}

#[test]
fn a_call_whose_link_no_thread_can_run_ends_for_want_of_room_for_everyone_on_it() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let local = handle.identity(id("NJ7P"), VHF).unwrap();
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let mut caller = handle
        .dial(key, Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("the first call");
    let mut router = handle.place_trying(id("W1AW"), local, None, by_the_router).expect("joined");

    let no_thread = std::io::Error::from(std::io::ErrorKind::WouldBlock);
    born(&mgmt_rx).not_started(&no_thread, &handle);

    assert_eq!(caller.read_now(), Some(session::Received::Closed(session::Closed::NoRoom)));
    assert_eq!(router.read_now(), Some(session::Received::Closed(session::Closed::NoRoom)));
    assert_eq!(handle.link_count(), 0);
}

#[test]
fn a_peer_whose_link_no_thread_can_run_is_answered_with_a_dm() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (rose, _rose) = crossbeam_channel::bounded(1);
    let handle = handle.with_taps(Taps([(Owner::Rose, rose.into())].into()));
    handle.neighbors_are(Owner::Rose, BTreeSet::from([Via { id: id("KZ2X"), port: VHF }]));
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("KZ2X"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());
    assert!(port_rx.try_recv().is_err());

    let no_thread = std::io::Error::from(std::io::ErrorKind::WouldBlock);
    born(&mgmt_rx).not_started(&no_thread, &handle);

    let raw = port_rx.try_recv().expect("a DM refusing the call");
    assert_eq!(
        Frame::parse(&raw).expect("valid AX.25 frame"),
        Frame::response_u(id("KZ2X"), id("NJ7P"), Unnumbered::Dm, Final::Final)
    );
    assert_eq!(handle.link_count(), 0);
}

#[test]
fn two_ports_sharing_a_callsign_each_answer_to_it_and_a_call_arrives_on_the_port_that_heard_it() {
    let (handle, mgmt_rx, port_rxs) = test_handle(&["NJ7P", "NJ7P"]);
    let one = port::num(1);
    let two = port::num(2);
    // Either port is an identity for the callsign.
    assert_eq!(handle.identity(id("NJ7P"), one).map(|i| i.port()), Some(one));
    assert_eq!(handle.identity(id("NJ7P"), two).map(|i| i.port()), Some(two));
    assert!(handle.identity(id("W1AW"), one).is_none());

    // A SABM heard on port two builds the link on port two.
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(two, &sabm.encode());
    let _session = calls.accept_held();
    match mgmt_rx.try_recv().expect("a NewLink") {
        Command::NewLink(Born { key, .. }) => {
            assert_eq!(key, LinkKey::between(two, "N7LEM", "NJ7P"));
        }
        other => panic!("expected NewLink, got {other:?}"),
    }
    assert!(port_rxs[&one].try_recv().is_err(), "port one has nothing to say");
}

#[test]
fn a_listener_that_names_no_port_is_called_on_every_port() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf", "uhf"]);
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P-7")),
        crate::listener::Ports::Every,
    );
    let sabm = Frame::command_u(
        id("NJ7P-7"),
        id("N7LEM"),
        Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    let mut links = Vec::new();
    for port in [VHF, UHF] {
        handle.route_frame(port, &sabm.encode());
        let session = calls.accept_held();
        let born = match mgmt_rx.try_recv().expect("a NewLink") {
            Command::NewLink(born) => born,
            other => panic!("expected NewLink, got {other:?}"),
        };
        assert_eq!(born.key, LinkKey::between(port, "N7LEM", "NJ7P-7"));
        links.push((session, born));
    }
}

fn broadcasts_tapped(tapped: &Receiver<FromLink>) -> Vec<(Via<port::Num>, Bytes)> {
    let broadcast = |from_link| match from_link {
        FromLink::Broadcast { via, info } => (via, info),
        other => panic!("a broadcast, not {other:?}"),
    };
    tapped.try_iter().map(broadcast).collect()
}

fn ui_from_n7lem(dst: &str, pid: urf_protocol::ax25::Pid, info: &[u8]) -> Bytes {
    Frame::ui(id(dst), id("N7LEM"), &[], pid, info).encode()
}

#[test]
fn only_a_ui_frame_to_nodes_under_the_netrom_pid_goes_to_the_routers_tap() {
    use urf_protocol::ax25::Pid;
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["NJ7P"]);
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    let (rose_tx, rose_rx) = crossbeam_channel::unbounded();
    let handle = handle
        .with_taps(Taps([(Owner::Netrom, netrom_tx.into()), (Owner::Rose, rose_tx.into())].into()));

    handle.route_frame(VHF, &ui_from_n7lem("QST", Pid::NetRom, b"to QST"));
    handle.route_frame(VHF, &ui_from_n7lem("NODES", Pid::NoLayer3, b"text"));
    handle.route_frame(VHF, &ui_from_n7lem("NODES", Pid::NetRom, b"nodes"));

    let n7lem = Via { id: id("N7LEM"), port: VHF };
    assert_eq!(broadcasts_tapped(&netrom_rx), [(n7lem, Bytes::from_static(b"nodes"))]);
    assert!(rose_rx.try_recv().is_err(), "ROSE has no use for one");
}

#[test]
fn a_nodes_broadcast_is_not_kept_for_a_node_that_does_no_netrom() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["NJ7P"]);
    let (netrom_tx, netrom_rx) = crossbeam_channel::unbounded();
    let handle = handle.with_taps(Taps([(Owner::Netrom, netrom_tx.into())].into()));
    handle.answer_on(VHF, port::Answers { address: Some(id("NJ7P")), ..port::Answers::default() });

    handle.route_frame(VHF, &ui_from_n7lem("NODES", urf_protocol::ax25::Pid::NetRom, b"nodes"));

    assert_eq!(broadcasts_tapped(&netrom_rx), []);
}

#[test]
fn a_nodes_broadcast_the_routers_tap_has_no_room_for_is_lost() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["NJ7P"]);
    let (netrom_tx, netrom_rx) = crossbeam_channel::bounded(1);
    let handle = handle.with_taps(Taps([(Owner::Netrom, netrom_tx.into())].into()));

    for info in [b"first", b"later"] {
        handle.route_frame(VHF, &ui_from_n7lem("NODES", urf_protocol::ax25::Pid::NetRom, info));
    }

    let n7lem = Via { id: id("N7LEM"), port: VHF };
    assert_eq!(broadcasts_tapped(&netrom_rx), [(n7lem, Bytes::from_static(b"first"))]);
}

struct HearingFlexnet {
    handle: Handle,
    flexnet: Receiver<FromLink>,
    netrom: Receiver<FromLink>,
}

impl HearingFlexnet {
    fn on_vhf_which_finds_and_uhf_which_does_not() -> Self {
        let port = |name: &str| {
            let (tx, _) = crossbeam_channel::unbounded();
            port::Mac::station_for_tests(name, "NJ7P", tx)
        };
        let (vhf, uhf) = (port("vhf").finding_flexnet_neighbors(), port("uhf"));
        for mac in [&vhf, &uhf] {
            mac.also_runs(Owner::Flexnet);
        }
        let ports = BTreeMap::from([(VHF, Arc::new(vhf)), (UHF, Arc::new(uhf))]);
        let (handle, _) = Handle::new(Arc::new(ports), id("NJ7P"));
        let (netrom_tx, netrom) = crossbeam_channel::unbounded();
        let (flexnet_tx, flexnet) = crossbeam_channel::unbounded();
        let taps = [(Owner::Netrom, netrom_tx.into()), (Owner::Flexnet, flexnet_tx.into())];
        Self { handle: handle.with_taps(Taps(taps.into())), flexnet, netrom }
    }

    fn tapped_after(&self, port: port::Num, raw: &[u8]) -> Vec<(Via<port::Num>, Bytes)> {
        self.handle.route_frame(port, raw);
        broadcasts_tapped(&self.flexnet)
    }
}

#[test]
fn a_flexnet_announcement_goes_to_flexnets_tap_with_its_sender_and_port() {
    use urf_protocol::ax25::Pid;
    let station = HearingFlexnet::on_vhf_which_finds_and_uhf_which_does_not();
    let announcement = ui_from_n7lem("FLXNET", Pid::FlexNet, b"");
    let from_n7lem = (Via { id: id("N7LEM"), port: VHF }, Bytes::new());
    assert_eq!(station.tapped_after(VHF, &announcement), [from_n7lem]);
    assert_eq!(broadcasts_tapped(&station.netrom), []);
}

#[test]
fn only_a_ui_frame_to_flxnet_under_the_flexnet_pid_is_an_announcement() {
    use urf_protocol::ax25::Pid;
    let station = HearingFlexnet::on_vhf_which_finds_and_uhf_which_does_not();
    for (dst, pid) in [("FLXNET", Pid::NoLayer3), ("FLXNET", Pid::NetRom), ("NODES", Pid::FlexNet)]
    {
        assert_eq!(station.tapped_after(VHF, &ui_from_n7lem(dst, pid, b"")), []);
    }
    assert_eq!(broadcasts_tapped(&station.netrom), []);
}

#[test]
fn a_flexnet_announcement_is_not_taken_on_a_port_that_does_not_find_neighbors() {
    let station = HearingFlexnet::on_vhf_which_finds_and_uhf_which_does_not();
    let announcement = ui_from_n7lem("FLXNET", urf_protocol::ax25::Pid::FlexNet, b"");
    assert_eq!(station.tapped_after(UHF, &announcement), []);
}

#[test]
fn a_flexnet_announcement_is_not_taken_while_no_flexnet_node_is_configured() {
    let station = HearingFlexnet::on_vhf_which_finds_and_uhf_which_does_not();
    station.handle.mac(VHF).unwrap().stops_running(Owner::Flexnet);
    let announcement = ui_from_n7lem("FLXNET", urf_protocol::ax25::Pid::FlexNet, b"");
    assert_eq!(station.tapped_after(VHF, &announcement), []);
}

#[test]
fn a_flexnet_announcement_with_a_digipeater_in_its_path_is_not_taken() {
    let station = HearingFlexnet::on_vhf_which_finds_and_uhf_which_does_not();
    for repeated in [true, false] {
        let pid = urf_protocol::ax25::Pid::FlexNet;
        let mut announcement = Frame::ui(id("FLXNET"), id("N7LEM"), &[], pid, b"");
        announcement.along(&[(id("K1MAL"), repeated)]);
        assert_eq!(station.tapped_after(VHF, &announcement.encode()), []);
    }
}

#[test]
fn a_nodes_broadcast_still_goes_to_the_router_on_a_port_that_finds_flexnet_neighbors() {
    let station = HearingFlexnet::on_vhf_which_finds_and_uhf_which_does_not();
    let nodes = ui_from_n7lem("NODES", urf_protocol::ax25::Pid::NetRom, b"nodes");
    assert_eq!(station.tapped_after(VHF, &nodes), []);
    let from_n7lem = (Via { id: id("N7LEM"), port: VHF }, Bytes::from_static(b"nodes"));
    assert_eq!(broadcasts_tapped(&station.netrom), [from_n7lem]);
}

#[test]
fn a_link_to_the_node_is_the_network_layers_from_a_neighbor_and_greeted_from_anyone_else() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["NJ7P"]);
    let (netrom_tx, _netrom_rx) = crossbeam_channel::unbounded();
    let handle = handle.with_taps(Taps([(Owner::Netrom, netrom_tx.into())].into()));
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );
    handle.neighbors_are(Owner::Netrom, BTreeSet::from([Via { id: id("N7LEM"), port: VHF }]));
    let admitted = |caller: &str| {
        let sabm = Frame::command_u(
            id("NJ7P"),
            id(caller),
            urf::ax25::codec::Unnumbered::Sabm,
            urf_protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm.encode());
        match mgmt_rx.try_recv().expect("a NewLink") {
            Command::NewLink(Born {
                origin: Origin { opened: Opened::Inbound(admitted), .. },
                registered,
                ..
            }) => (admitted, registered),
            other => panic!("expected an inbound NewLink, got {other:?}"),
        }
    };

    let (from_a_neighbor, _linked) = admitted("N7LEM");
    assert_eq!(from_a_neighbor, Admitted::NetworkLayer);
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("W1AW"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());
    assert!(mgmt_rx.try_recv().is_err(), "a call for the text service is held, not linked");
    let _session = calls.accept_held();
    match mgmt_rx.try_recv().expect("a NewLink once accepted") {
        Command::NewLink(Born {
            origin: Origin { opened: Opened::Inbound(admitted), .. }, ..
        }) => {
            assert_eq!(admitted, Admitted::TextService);
        }
        other => panic!("expected an inbound NewLink, got {other:?}"),
    }
}

#[test]
fn the_answers_to_a_call_placed_for_an_operator_reach_its_link() {
    let (handle, mgmt_rx, port_rxs) = test_handle(&["NJ7P"]);
    // An SABM to the operator before any call is nobody's here.
    let sabm = Frame::command_u(
        id("KZ2X"),
        id("W1AW"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(VHF, &sabm.encode());
    assert!(mgmt_rx.try_recv().is_err(), "no link is built for it");
    assert!(port_rxs[&VHF].try_recv().is_err(), "and it is not answered");

    let key = LinkKey::between(VHF, "W1AW", "KZ2X");
    let _session = handle
        .dial(key, Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("room for the link");
    let link = born(&mgmt_rx);
    assert_eq!(link.key, LinkKey::between(VHF, "W1AW", "KZ2X"));

    let ua = Frame::response_u(
        id("KZ2X"),
        id("W1AW"),
        urf::ax25::codec::Unnumbered::Ua,
        urf_protocol::ax25::Final::Final,
    );
    handle.route_frame(VHF, &ua.encode());
    assert_eq!(
        link.inbox.frames.try_recv().map(|frame| *frame.src_id()),
        Ok(id("W1AW")),
        "W1AW's answer to KZ2X is the link's"
    );
}

#[test]
fn an_identity_is_an_address_on_the_port_that_answers_to_it() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

    let own = handle.identity(id("NJ7P"), VHF).expect("the port's callsign");
    assert_eq!((own.id(), own.port()), (id("NJ7P"), VHF));
    let alias = handle.identity(id("RELAY"), VHF).expect("an alias, on the port named");
    assert_eq!((alias.id(), alias.port()), (id("RELAY"), VHF));

    assert_eq!(handle.identity(id("W1AW"), VHF), None, "an address of nobody's");
    assert_eq!(handle.identity(id("NJ7P"), port::num(2)), None, "our address, but not that port's");
}

#[test]
fn a_callsign_a_session_listens_on_is_an_address_of_the_port_it_listens_on() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

    assert_eq!(handle.identity(id("NJ7P-4"), VHF), None, "a service SSID nobody has registered");

    let (_listener, _calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P-4")),
        crate::listener::Ports::Every,
    );

    let bbs =
        handle.identity(id("NJ7P-4"), VHF).expect("the BBS answers on the port it listens on");
    assert_eq!((bbs.id(), bbs.port()), (id("NJ7P-4"), VHF));
    assert!(handle.answers_to(VHF, id("NJ7P-4")));
}

#[test]
fn a_call_with_no_room_for_a_link_is_refused_as_such() {
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(VHF, Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx)));
    let (handle, _mgmt_rx) = Handle::with_max_links(Arc::new(ports), 1);
    handle.start_ports();
    let to = |call| {
        handle.dial(
            LinkKey::between(VHF, call, "NJ7P"),
            Route::through(vec![]),
            None,
            &[],
            IfLinked::Ride,
        )
    };

    let _first = to("W1AW").expect("the one link there is room for");
    assert!(matches!(to("K7ABC"), Err(CallRefused::AtCapacity)));
}

#[test]
fn route_frame_ax25_digipeat_self_test_no_retransmit() {
    // Self-test: NJ7P sends to NJ7P via RELAY. We are NJ7P with
    // alias RELAY. After marking H, path is complete and dst is us
    // — deliver without retransmitting.
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );

    let frame = Frame::command_u(
        id("NJ7P"),
        id("NJ7P"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    )
    .with_digipeaters(&[id("RELAY")]);
    let raw = frame.encode();
    handle.route_frame(VHF, &raw);
    let _session = calls.accept_held();

    // Should NOT retransmit (we're the final destination).
    assert!(
        port_rx.try_recv().is_err(),
        "should not retransmit when we are both digipeater and destination"
    );
    // Should create a link (frame delivered to us).
    let cmd = mgmt_rx.try_recv().expect("expected NewLink for self-test");
    assert!(matches!(cmd, Command::NewLink(Born { .. })));
}

#[test]
fn route_frame_ax25_consecutive_hops_no_intermediate_transmit() {
    // Path: A→B(H=1)→us1→us2→C→us. We are NJ7P with aliases
    // RELAY and WIDE. Consecutive hops us1=RELAY, us2=WIDE should
    // both be marked without retransmitting between them.
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY", "WIDE"]);

    // B already repeated, RELAY and WIDE unrepeated, then OTHER.
    // Use parse/encode roundtrip to build the frame with mixed H-bits.
    let frame = Frame::command_u(
        id("VK3XX"),
        id("N7LEM"),
        Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
        urf_protocol::ax25::Poll::NoPoll,
    )
    .with_digipeaters(&[id("RELAY"), id("WIDE"), id("OTHER")]);
    let raw = frame.encode();
    handle.route_frame(VHF, &raw);

    // Should retransmit once (after marking both RELAY and WIDE).
    let transmitted = port_rx.try_recv().expect("expected single retransmit");
    let retx = Frame::parse(&transmitted).unwrap();
    // RELAY and WIDE marked, OTHER still unrepeated.
    assert!(!retx.path_complete(), "OTHER should still be unrepeated");

    // Only ONE transmission (no intermediate retransmit between RELAY and WIDE).
    assert!(port_rx.try_recv().is_err(), "should be exactly one retransmit, not two");
}

#[test]
fn route_frame_ax25_existing_link_routes_frame() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");

    // Pre-insert a link.
    let (link_tx, link_rx) = crossbeam_channel::bounded(64);
    handle.insert_link(key, LinkEntry::fed_by(link_tx));

    // Send a frame for existing link.
    let frame = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    let raw = frame.encode();
    handle.route_frame(VHF, &raw);

    // Frame should arrive on existing link's channel.
    let received = link_rx.try_recv().expect("frame should route to existing link");
    assert_eq!(*received.dst_id(), id("NJ7P"));
}

#[test]
fn a_call_of_ours_heard_repeated_goes_to_the_link_that_placed_it() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (link_tx, link_rx) = crossbeam_channel::bounded(64);
    handle.insert_link(LinkKey::between(VHF, "N7LEM", "NJ7P"), LinkEntry::fed_by(link_tx));
    let mut sabm = Frame::command_u(
        id("N7LEM"),
        id("NJ7P"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    sabm.along(&[(id("VK3XX"), false)]);
    handle.route_frame(VHF, &sabm.encode());
    assert!(link_rx.try_recv().is_err());
    sabm.along(&[(id("VK3XX"), true)]);
    handle.route_frame(VHF, &sabm.encode());
    let heard = link_rx.try_recv().expect("the link hears its own call repeated");
    assert_eq!(heard.path().hops().collect::<Vec<_>>(), [(id("VK3XX"), true)]);
}

#[test]
fn route_frame_arngll_relay() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);

    // Build ARNGLL data frame with relay = NJ7P, direction Inbound.
    let arngll_info = protocol::arngll::FrameInfo::data(
        ham("X1X"),
        ham("HUXLEY"),
        Some((ham("NJ7P"), protocol::arngll::Direction::Inbound)),
    );
    let raw = arngll_info.to_vec(b"test-payload");
    handle.route_frame(VHF, &raw);

    // Should produce a relayed frame (direction flipped).
    let transmitted = port_rx.try_recv().expect("expected relayed ARNGLL frame");
    let relayed = Some((ham("NJ7P"), protocol::arngll::Direction::Outbound));
    assert_eq!(
        transmitted.to_vec(),
        protocol::arngll::FrameInfo::data(ham("X1X"), ham("HUXLEY"), relayed)
            .to_vec(b"test-payload")
    );
    assert!(port_rx.try_recv().is_err());
}

#[test]
fn a_frame_that_asks_for_an_ack_is_relayed_once_when_there_is_no_room_to_wait_for_it() {
    use protocol::arngll::{Direction, FrameInfo};
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (relaying, mut relayed) = tokio::sync::mpsc::channel(1);
    let handle = handle.with_relaying(relaying);
    let through_us = |direction| {
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((ham("NJ7P"), direction)))
            .with_ack_requested(true)
    };
    let raw = through_us(Direction::Inbound).to_vec(b"hi");
    handle.route_frame(VHF, &raw);
    handle.route_frame(VHF, &raw);
    assert_eq!(
        relayed.try_recv(),
        Ok(crate::arngll::Relaying {
            port: VHF,
            frame: through_us(Direction::Outbound),
            raw: through_us(Direction::Outbound).to_vec(b"hi").into(),
        })
    );
    assert!(relayed.try_recv().is_err());
    let onward = port_rx.try_recv().expect("sent on once");
    assert_eq!(onward.to_vec(), through_us(Direction::Outbound).to_vec(b"hi"));
    assert!(port_rx.try_recv().is_err(), "the relay sends no ack");

    let request = protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: None }.encode();
    let asks = |direction| {
        through_us(direction).as_type(protocol::arngll::FrameType::MacCommand).to_vec(&request)
    };
    handle.route_frame(VHF, &asks(Direction::Inbound));
    assert!(relayed.try_recv().is_err(), "only a data frame waits for an ack");
    assert_eq!(port_rx.try_recv().unwrap().to_vec(), asks(Direction::Outbound));
}

#[test]
fn a_relay_that_is_or_shares_the_destination_takes_the_frame_as_it_sent_it_on() {
    use protocol::arngll::{Direction, FrameInfo};
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let heard = arngll_heard_by(&handle, "NJ7P-3");
    let through_us = |to, direction| {
        FrameInfo::data(to, ham("N7LEM"), Some((ham("NJ7P"), direction))).with_ack_requested(true)
    };
    for (to, asks) in [(ham("NJ7P-3"), true), (HamAddr::BROADCAST, false)] {
        handle.route_frame(VHF, &through_us(to, Direction::Inbound).to_vec(b"hi"));
        let onward = port_rx.try_recv().expect("sent on");
        assert_eq!(onward.to_vec(), through_us(to, Direction::Outbound).to_vec(b"hi"));
        let ack = port_rx.try_recv().ok().map(|sent| sent.to_vec());
        let acs = protocol::arngll::relay::acknowledgment(&onward);
        let from_us = protocol::arngll::relay::Ack { acs, from: to }.frame().to_vec(&[]);
        assert_eq!(ack, asks.then_some(from_us));
        let packet = heard.try_arngll().expect("heard");
        assert_eq!(
            packet.relayed.and_then(|relayed| relayed.direction),
            Some(urf::arngll::wire::Direction::FromRelay)
        );
    }
}

#[test]
fn an_arngll_frame_is_acknowledged_only_when_it_was_for_us() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let us = ham("NJ7P");
    let them = ham("N7LEM");
    let other = ham("W1AW");

    // For us: acknowledged, from us, naming the frame's checksum.
    let raw = protocol::arngll::FrameInfo::data(us, them, None)
        .with_ack_requested(true)
        .to_vec(b"for us");
    handle.route_frame(VHF, &raw);
    let sent = port_rx.try_recv().expect("an ack");
    let (ack, _) = protocol::arngll::FrameInfo::parse(&sent).unwrap();
    assert_eq!(ack.frame_type(), protocol::arngll::FrameType::Ack);
    assert_eq!(ack.src(), us);
    assert_eq!(ack.ack_crc(), protocol::arngll::relay::acknowledgment(&raw));
    assert!(port_rx.try_recv().is_err(), "one ack, nothing else");

    // For another station: not ours to acknowledge.
    let raw = protocol::arngll::FrameInfo::data(other, them, None)
        .with_ack_requested(true)
        .to_vec(b"not for us");
    handle.route_frame(VHF, &raw);
    assert!(port_rx.try_recv().is_err(), "nothing sent");
}

const fn mode(modulation: Modulation, framing: Framing) -> Mode {
    Mode { modulation, framing }
}

fn handle_in(
    medium: crate::config::Medium,
    listed: &[Mode],
) -> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = port::Mac::station_for_tests("vhf", "NJ7P", port_tx).with_medium(medium);
    let (handle, mgmt_rx) =
        Handle::new(Arc::new(BTreeMap::from([(VHF, Arc::new(mac))])), id("NJ7P"));
    handle.modem_lists(VHF, listed.to_vec());
    (handle, mgmt_rx, port_rx)
}

fn arngll_for_us_heard_in(handle: &Handle, mode: Option<Mode>) {
    let raw = protocol::arngll::FrameInfo::data(ham("NJ7P"), ham("N7LEM"), None)
        .with_ack_requested(true)
        .to_vec(b"for us");
    let reception = Reception { mode, level: 0.5, noise_floor: 0.1, snr_db: 14.0, corrected: None };
    handle.route_frame_at(VHF, &raw, Some(reception), Instant::now());
}

fn arngll_through_us(handle: &Handle) {
    let relay = Some((ham("NJ7P"), protocol::arngll::Direction::Inbound));
    let raw = protocol::arngll::FrameInfo::data(ham("X1X"), ham("HUXLEY"), relay).to_vec(b"hi");
    handle.route_frame(VHF, &raw);
}

#[test]
fn on_an_fx25_port_arngll_is_relayed_and_acknowledged_in_hdlc_and_ax25_goes_in_fx25() {
    let fx25 = mode(Modulation::Afsk1200, Framing::Fx25);
    let hdlc = mode(Modulation::Afsk1200, Framing::Hdlc);
    let (handle, _mgmt_rx, port_rx) = handle_in(crate::config::Medium::Radio(fx25), &[]);
    arngll_through_us(&handle);
    arngll_for_us_heard_in(&handle, Some(hdlc));
    arngll_for_us_heard_in(&handle, None);
    let ui = Frame::ui(id("N7LEM"), id("NJ7P"), &[], urf_protocol::ax25::Pid::NoLayer3, b"hello");
    handle.transmit_on_port(VHF, &ui, None);
    let modes: Vec<_> = port_rx.try_iter().map(|leaving| leaving.mode).collect();
    assert_eq!(modes, [Some(hdlc), Some(hdlc), Some(hdlc), Some(fx25)]);
}

#[test]
fn on_an_il2p_port_arngll_goes_in_hdlc_and_ax25_in_il2p() {
    let il2p = mode(Modulation::Afsk1200, Framing::Il2p);
    let hdlc = mode(Modulation::Afsk1200, Framing::Hdlc);
    let (handle, _mgmt_rx, port_rx) = handle_in(crate::config::Medium::Radio(il2p), &[il2p]);
    arngll_through_us(&handle);
    arngll_for_us_heard_in(&handle, Some(hdlc));
    let raw = protocol::arngll::FrameInfo::data(ham("N7LEM"), ham("NJ7P"), None).to_vec(b"hello");
    handle.transmit_arngll(VHF, raw.into(), None, urf::arngll::link::Framing::Hdlc);
    let ui = Frame::ui(id("N7LEM"), id("NJ7P"), &[], urf_protocol::ax25::Pid::NoLayer3, b"hello");
    handle.transmit_on_port(VHF, &ui, None);
    let modes: Vec<_> = port_rx.try_iter().map(|leaving| leaving.mode).collect();
    assert_eq!(modes, [Some(hdlc), Some(hdlc), Some(hdlc), Some(il2p)]);
}

#[test]
fn an_arngll_frame_goes_in_the_modulation_its_sender_names_or_else_in_the_default_one() {
    let fx25 = mode(Modulation::Afsk1200, Framing::Fx25);
    let (handle, _mgmt_rx, port_rx) = handle_in(crate::config::Medium::Radio(fx25), &[]);
    let raw = protocol::arngll::FrameInfo::data(ham("N7LEM"), ham("NJ7P"), None).to_vec(b"hello");
    let raw = Bytes::from(raw);
    let hdlc = urf::arngll::link::Framing::Hdlc;
    handle.transmit_arngll(VHF, raw.clone(), Some(Modulation::G3ruh9600), hdlc);
    handle.transmit_arngll(VHF, raw, None, hdlc);
    let modes: Vec<_> = port_rx.try_iter().map(|leaving| leaving.mode).collect();
    let named = mode(Modulation::G3ruh9600, Framing::Hdlc);
    let default = mode(Modulation::Afsk1200, Framing::Hdlc);
    assert_eq!(modes, [Some(named), Some(default)]);
}

#[test]
fn an_arngll_frame_is_acknowledged_in_hdlc_in_the_modulation_it_was_heard_in() {
    let default = mode(Modulation::Afsk1200, Framing::Il2p);
    let hdlc = mode(Modulation::G3ruh9600, Framing::Hdlc);
    let (handle, _mgmt_rx, port_rx) = handle_in(crate::config::Medium::Radio(default), &[]);
    arngll_for_us_heard_in(&handle, Some(hdlc));
    arngll_for_us_heard_in(&handle, Some(mode(Modulation::G3ruh9600, Framing::Fx25)));
    let modes: Vec<_> = port_rx.try_iter().map(|leaving| leaving.mode).collect();
    assert_eq!(modes, [Some(hdlc), Some(hdlc)]);
}

#[test]
fn where_the_default_mode_is_802_15_4_arngll_goes_in_hdlc_and_ax25_in_802_15_4() {
    let ieee802154 = mode(Modulation::Oqpsk, Framing::Ieee802154);
    let hdlc = mode(Modulation::Oqpsk, Framing::Hdlc);
    let (handle, _mgmt_rx, port_rx) = handle_in(crate::config::Medium::Radio(ieee802154), &[]);
    arngll_through_us(&handle);
    arngll_for_us_heard_in(&handle, Some(hdlc));
    let ui = Frame::ui(id("N7LEM"), id("NJ7P"), &[], urf_protocol::ax25::Pid::NoLayer3, b"hello");
    handle.transmit_on_port(VHF, &ui, None);
    let modes: Vec<_> = port_rx.try_iter().map(|leaving| leaving.mode).collect();
    assert_eq!(modes, [Some(hdlc), Some(hdlc), Some(ieee802154)]);
}

#[test]
fn on_a_wire_arngll_goes_in_no_mode() {
    let rate = std::num::NonZeroU32::new(64000).unwrap();
    let (handle, _mgmt_rx, port_rx) = handle_in(crate::config::Medium::Wire { rate }, &[]);
    arngll_through_us(&handle);
    arngll_for_us_heard_in(&handle, None);
    let modes: Vec<_> = port_rx.try_iter().map(|leaving| leaving.mode).collect();
    assert_eq!(modes, [None, None]);
}

fn arngll_heard_by(
    handle: &Handle,
    call: &str,
) -> crate::listener::Arrivals<urf::arngll::wire::Received> {
    let bound = handle.listeners().bind_arngll(VHF, ham(call), Vec::new(), None);
    handle.listeners().listen_arngll(bound).expect("nobody listens on it yet")
}

#[test]
fn a_secured_frame_on_a_port_with_no_keys_is_not_acknowledged_or_heard() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let heard = arngll_heard_by(&handle, "NJ7P");
    let us = ham("NJ7P");
    let them = ham("N7LEM");
    let security = protocol::arngll::Security::authenticated(
        protocol::arngll::KeyId::Index(1),
        1,
        protocol::arngll::MicLen::Octets8,
    );
    let raw = protocol::arngll::FrameInfo::data(us, them, None)
        .with_ack_requested(true)
        .with_security(Some(security))
        .to_vec(b"sealed");

    handle.route_frame(VHF, &raw);

    assert!(port_rx.try_recv().is_err(), "no ack");
    assert!(heard.try_arngll().is_none(), "not heard");
}

#[test]
fn a_frame_of_another_network_is_neither_delivered_nor_acknowledged_nor_relayed() {
    use protocol::arngll::{Direction, FrameInfo, NetworkId};
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (relaying, mut relayed) = tokio::sync::mpsc::channel(1);
    let handle = handle.with_relaying(relaying);
    let heard = arngll_heard_by(&handle, "NJ7P");
    let (us, them) = (ham("NJ7P"), ham("N7LEM"));
    let through_us = Some((us, Direction::Inbound));
    let frames = |network| {
        [FrameInfo::data(us, them, None), FrameInfo::data(ham("W1AW"), them, through_us)].map(
            |info| info.with_ack_requested(true).on_network(NetworkId::new(network)).to_vec(b"hi"),
        )
    };
    for raw in frames(8) {
        handle.route_frame(VHF, &raw);
    }
    assert!(heard.try_arngll().is_none(), "not delivered");
    assert!(port_rx.try_recv().is_err(), "nothing sent");
    assert!(relayed.try_recv().is_err(), "not relayed");

    for raw in frames(0) {
        handle.route_frame(VHF, &raw);
    }
    assert!(heard.try_arngll().is_some());
    assert_eq!(port_rx.try_iter().count(), 1, "the Ack of the frame to us");
    assert!(relayed.try_recv().is_ok());
}

#[test]
fn a_frame_to_all_nodes_is_heard_and_not_acknowledged() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let heard = arngll_heard_by(&handle, "NJ7P");
    let them = ham("N7LEM");
    let raw = protocol::arngll::FrameInfo::data(HamAddr::BROADCAST, them, None)
        .with_ack_requested(true)
        .to_vec(b"cq");
    handle.route_frame(VHF, &raw);
    let packet = heard.try_arngll().expect("heard");
    assert_eq!(packet.source.ham_addr(), them);
    assert_eq!(packet.destination, urf::arngll::wire::Destination::AllStations);
    assert_eq!(packet.relayed, None);
    assert!(port_rx.try_recv().is_err(), "all nodes are acknowledged by nobody");
}

#[test]
fn a_frame_to_us_through_a_relay_is_heard_with_the_relay_and_the_way_it_was_going() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let heard = arngll_heard_by(&handle, "NJ7P");
    let us = ham("NJ7P");
    let them = ham("N7LEM");
    let relay = ham("W1AW");

    // Sent on by the relay: heard, acknowledged in our
    // name, and not relayed again.
    let raw = protocol::arngll::FrameInfo::data(
        us,
        them,
        Some((relay, protocol::arngll::Direction::Outbound)),
    )
    .with_ack_requested(true)
    .to_vec(b"relayed");
    handle.route_frame(VHF, &raw);
    let packet = heard.try_arngll().expect("heard");
    let station = |addr| urf::arngll::Address::of(addr).expect("a station's address");
    assert_eq!(packet.source, station(them));
    assert_eq!(packet.destination, urf::arngll::wire::Destination::Station(station(us)));
    assert_eq!(
        packet.relayed,
        Some(urf::arngll::wire::Relayed {
            relay: station(relay),
            direction: Some(urf::arngll::wire::Direction::FromRelay),
        })
    );
    let sent = port_rx.try_recv().expect("an ack");
    let (ack, _) = protocol::arngll::FrameInfo::parse(&sent).unwrap();
    assert_eq!(ack.frame_type(), protocol::arngll::FrameType::Ack);
    assert_eq!(ack.src(), us);
    assert!(port_rx.try_recv().is_err(), "the relay's frame goes no further");
}

#[test]
fn a_frame_to_us_or_to_all_on_its_way_to_a_relay_is_taken_only_once_the_relay_has_sent_it_on() {
    use protocol::arngll::{Direction, FrameInfo, FrameType};
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let heard = arngll_heard_by(&handle, "NJ7P");
    let through_w1aw = |to, direction| {
        FrameInfo::data(to, ham("N7LEM"), Some((ham("W1AW"), direction))).with_ack_requested(true)
    };
    for (to, acks) in [(ham("NJ7P"), 1), (HamAddr::BROADCAST, 0)] {
        handle.route_frame(VHF, &through_w1aw(to, Direction::Inbound).to_vec(b"hi"));
        assert!(heard.try_arngll().is_none());
        assert!(port_rx.try_recv().is_err(), "not acknowledged");
        handle.route_frame(VHF, &through_w1aw(to, Direction::Outbound).to_vec(b"hi"));
        assert!(heard.try_arngll().is_some());
        assert!(heard.try_arngll().is_none());
        assert_eq!(port_rx.try_iter().count(), acks);
    }

    let request = protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: None }.encode();
    let asks = |direction| {
        through_w1aw(ham("NJ7P"), direction).as_type(FrameType::MacCommand).to_vec(&request)
    };
    let beacons = handle.mac(VHF).unwrap().beacons();
    handle.route_frame(VHF, &asks(Direction::Inbound));
    assert_eq!(beacons.until_due(Instant::now()), None);
    handle.route_frame(VHF, &asks(Direction::Outbound));
    assert_eq!(beacons.until_due(Instant::now()), Some(Duration::ZERO));
}

#[test]
fn a_beacon_request_is_answered_at_once_when_to_us_and_after_a_backoff_when_to_all() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let mac = handle.mac(VHF).unwrap().clone();
    let us = ham("NJ7P");
    let them = ham("N7LEM");
    let nonce = protocol::arngll::beacon::Nonce::new(&[1, 2, 3, 4]).unwrap();
    let request =
        protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: Some(nonce.clone()) }.encode();

    // To us: due now, echoing the nonce.
    let raw = protocol::arngll::FrameInfo::data(us, them, None)
        .as_type(protocol::arngll::FrameType::MacCommand)
        .to_vec(&request);
    handle.route_frame(VHF, &raw);
    let now = Instant::now();
    assert_eq!(mac.beacons().until_due(now), Some(Duration::ZERO));
    let (frame, payload) = mac.beacons().due(now, Some(us)).expect("the answer");
    assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
    assert_eq!(frame.src(), us);
    assert_eq!(protocol::arngll::beacon::Beacon::parse(&payload).unwrap().nonce, Some(nonce));

    // To all nodes: due after a back-off within the bound.
    let raw = protocol::arngll::FrameInfo::data(HamAddr::BROADCAST, them, None)
        .as_type(protocol::arngll::FrameType::MacCommand)
        .to_vec(&request);
    handle.route_frame(VHF, &raw);
    let until = mac.beacons().until_due(Instant::now()).expect("an answer due");
    assert!(until <= crate::beacon::MAX_BACKOFF);
    assert!(port_rx.try_recv().is_err(), "the port thread sends it, not the switch");
}

fn secured_handle(
    counter_file: &std::path::Path,
    local: &str,
    peer: &str,
) -> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    let key = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
    let security = crate::config::ArngllSecurity::keyless(counter_file.to_path_buf());
    handle_secured_by(security.sharing(peer, key), local)
}

fn handle_secured_by(
    security: crate::config::ArngllSecurity,
    local: &str,
) -> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    handle_secured_on(crate::config::PortConfig::for_tests("vhf"), security, local)
}

fn handle_secured_on(
    port: crate::config::PortConfig,
    security: crate::config::ArngllSecurity,
    local: &str,
) -> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    let config = crate::config::PortConfig {
        arngll: crate::config::PortArngll {
            security: Some(security),
            ..crate::config::PortArngll::default()
        },
        ..port
    };
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac =
        port::Mac::configured_as(&config, id(local), ham(local), BTreeMap::new(), port_tx).unwrap();
    let (handle, mgmt_rx) =
        Handle::new(Arc::new(BTreeMap::from([(VHF, Arc::new(mac))])), id(local));
    (handle, mgmt_rx, port_rx)
}

fn finds(
    (hearer, sends): (&Handle, &crossbeam_channel::Receiver<port::Leaving>),
    peer: &Handle,
    first: &protocol::arngll::FrameInfo,
) {
    let mac = peer.mac(VHF).unwrap();
    hearer.route_frame(VHF, &mac.arngll_frame(first, b"first").unwrap());
    peer.route_frame(VHF, &sends.try_recv().expect("a beacon request"));
    let (beacon, says) = mac.beacons().due(Instant::now(), None).expect("the answer");
    hearer.route_frame(VHF, &mac.arngll_frame(&beacon, &says).unwrap());
    assert!(sends.try_recv().is_err());
}

#[test]
fn a_station_not_known_is_asked_from_the_address_its_frame_was_for_and_heard_once_it_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "KZ2X");
    let heard = arngll_heard_by(&nj7p, "KZ2X");
    let mac = n7lem.mac(VHF).unwrap();
    let to_kz2x =
        protocol::arngll::FrameInfo::data(ham("KZ2X"), ham("N7LEM"), None).with_ack_requested(true);

    nj7p.route_frame(VHF, &mac.arngll_frame(&to_kz2x, b"first").unwrap());
    assert!(heard.try_arngll().is_none());
    let asked = nj7p_sends.try_recv().expect("a beacon request");
    let (request, _) = protocol::arngll::FrameInfo::parse(&asked).unwrap();
    assert_eq!(request.frame_type(), protocol::arngll::FrameType::MacCommand);
    assert_eq!((request.src(), request.dst()), (ham("KZ2X"), ham("N7LEM")));
    assert!(nj7p_sends.try_recv().is_err(), "not acknowledged");

    n7lem.route_frame(VHF, &asked);
    let (beacon, says) = mac.beacons().due(Instant::now(), None).expect("the answer");
    nj7p.route_frame(VHF, &mac.arngll_frame(&beacon, &says).unwrap());
    nj7p.route_frame(VHF, &mac.arngll_frame(&to_kz2x, b"again").unwrap());
    let packet = heard.try_arngll().expect("heard");
    assert_eq!(packet.payload, Bytes::from_static(b"again"));
    assert_eq!(nj7p_sends.try_iter().count(), 1, "the Ack");
}

#[test]
fn a_station_not_known_is_not_asked_for_a_frame_to_another_station() {
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "W1AW");
    let to_w1aw = protocol::arngll::FrameInfo::data(ham("W1AW"), ham("N7LEM"), None);
    let mac = n7lem.mac(VHF).unwrap();
    nj7p.route_frame(VHF, &mac.arngll_frame(&to_w1aw, b"not for us").unwrap());
    assert!(nj7p_sends.try_recv().is_err());
}

#[test]
fn a_beacon_request_to_an_address_bound_here_is_answered_from_it_and_one_to_another_is_not() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let _bound = handle.listeners().bind_arngll(VHF, ham("KZ2X"), Vec::new(), None);
    let request = protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: None }.encode();
    let mac = handle.mac(VHF).unwrap();
    let answered = |to| {
        let raw = protocol::arngll::FrameInfo::data(ham(to), ham("N7LEM"), None)
            .as_type(protocol::arngll::FrameType::MacCommand)
            .to_vec(&request);
        handle.route_frame(VHF, &raw);
        let (beacon, _) = mac.beacons().due(Instant::now(), Some(ham("NJ7P")))?;
        Some((beacon.src(), beacon.dst()))
    };
    assert_eq!(answered("KZ2X"), Some((ham("KZ2X"), ham("N7LEM"))));
    assert_eq!(answered("W1AW"), None);
}

#[test]
fn a_peer_whose_counter_went_back_is_asked_for_one_beacon_not_one_a_frame() {
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let n7lem_counter = dir.path().join("n7lem.counter");
    let to_nj7p = protocol::arngll::FrameInfo::data(ham("NJ7P"), ham("N7LEM"), None);

    let (n7lem, _n7lem_mgmt, _n7lem_sends) = secured_handle(&n7lem_counter, "N7LEM", "NJ7P");
    finds((&nj7p, &nj7p_sends), &n7lem, &to_nj7p);
    for _ in 0..10 {
        let early = n7lem.mac(VHF).unwrap().arngll_frame(&to_nj7p, b"early").unwrap();
        nj7p.route_frame(VHF, &early);
    }
    assert!(nj7p_sends.try_recv().is_err(), "every frame was fresh");

    std::fs::remove_file(&n7lem_counter).unwrap();
    let (n7lem, _n7lem_mgmt, _n7lem_sends) = secured_handle(&n7lem_counter, "N7LEM", "NJ7P");
    for _ in 0..3 {
        let stale = n7lem.mac(VHF).unwrap().arngll_frame(&to_nj7p, b"stale").unwrap();
        nj7p.route_frame(VHF, &stale);
    }

    let asked = nj7p_sends.try_recv().expect("a beacon request");
    let (request, _) = protocol::arngll::FrameInfo::parse(&asked).unwrap();
    assert_eq!(request.frame_type(), protocol::arngll::FrameType::MacCommand);
    assert_eq!((request.src(), request.dst()), (ham("NJ7P"), ham("N7LEM")));
    assert!(nj7p_sends.try_recv().is_err(), "asked once for three frames refused");
}

#[test]
fn a_source_not_known_is_asked_through_its_relay_and_answers_through_it() {
    use protocol::arngll::{Direction, FrameInfo, FrameType};
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "NJ7P");
    let (w1aw, _w1aw_mgmt, w1aw_sends) = test_handle_with_digipeat("W1AW", &[]);
    let through_w1aw = |raw: &[u8]| {
        w1aw.route_frame(VHF, raw);
        w1aw_sends.try_recv().expect("sent on")
    };
    let relay = Some((ham("W1AW"), Direction::Inbound));
    let to_nj7p = FrameInfo::data(ham("NJ7P"), ham("N7LEM"), relay);
    let mac = n7lem.mac(VHF).unwrap();
    let heard = arngll_heard_by(&nj7p, "NJ7P");

    let first = mac.arngll_frame(&to_nj7p, b"first").unwrap();
    nj7p.route_frame(VHF, &through_w1aw(&first));
    assert!(heard.try_arngll().is_none());
    let request = nj7p_sends.try_recv().expect("a beacon request");
    let (asks, _) = FrameInfo::parse(&request).unwrap();
    assert_eq!(asks.frame_type(), FrameType::MacCommand);
    assert_eq!((asks.src(), asks.dst(), asks.relay()), (ham("NJ7P"), ham("N7LEM"), relay));

    n7lem.route_frame(VHF, &request);
    assert!(mac.beacons().due(Instant::now(), None).is_none(), "left to the relay");
    n7lem.route_frame(VHF, &through_w1aw(&request));
    let (beacon, says) = mac.beacons().due(Instant::now(), None).expect("the answer");
    assert_eq!((beacon.src(), beacon.dst(), beacon.relay()), (ham("N7LEM"), ham("NJ7P"), relay));
    nj7p.route_frame(VHF, &through_w1aw(&mac.arngll_frame(&beacon, &says).unwrap()));

    nj7p.route_frame(VHF, &through_w1aw(&mac.arngll_frame(&to_nj7p, b"second").unwrap()));
    assert_eq!(heard.try_arngll().expect("heard").payload, Bytes::from_static(b"second"));
    assert!(nj7p_sends.try_recv().is_err());
}

#[test]
fn a_frame_on_its_way_to_a_relay_does_not_use_its_counter_up() {
    use protocol::arngll::{Direction, FrameInfo};
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "NJ7P");
    finds((&nj7p, &nj7p_sends), &n7lem, &FrameInfo::data(ham("NJ7P"), ham("N7LEM"), None));
    let heard = arngll_heard_by(&nj7p, "NJ7P");
    let through_w1aw =
        FrameInfo::data(ham("NJ7P"), ham("N7LEM"), Some((ham("W1AW"), Direction::Inbound)));
    let toward = n7lem.mac(VHF).unwrap().arngll_frame(&through_w1aw, b"hi").unwrap();
    nj7p.route_frame(VHF, &toward);
    assert!(heard.try_arngll().is_none());
    nj7p.route_frame(VHF, &protocol::arngll::relay::sent_on(&toward));
    assert!(heard.try_arngll().is_some());
    assert!(nj7p_sends.try_recv().is_err());
}

#[test]
fn a_secured_frame_that_a_relay_repeats_is_acknowledged_again_and_delivered_once() {
    use protocol::arngll::relay::{Ack, acknowledgment, sent_on};
    use protocol::arngll::{Direction, FrameInfo, FrameType};
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "NJ7P");
    finds((&nj7p, &nj7p_sends), &n7lem, &FrameInfo::data(ham("NJ7P"), ham("N7LEM"), None));
    let heard = arngll_heard_by(&nj7p, "NJ7P");
    let through_w1aw =
        FrameInfo::data(ham("NJ7P"), ham("N7LEM"), Some((ham("W1AW"), Direction::Inbound)))
            .with_ack_requested(true);
    let onward = |payload: &[u8]| {
        sent_on(&n7lem.mac(VHF).unwrap().arngll_frame(&through_w1aw, payload).unwrap())
    };
    let [lost, first, second] = [b"lost", b"1st.", b"2nd."].map(|payload| onward(payload));
    for (raw, delivered) in [(&first, true), (&first, false), (&second, true), (&first, false)] {
        nj7p.route_frame(VHF, raw);
        assert_eq!(heard.try_arngll().is_some(), delivered);
        let ack = Ack { acs: acknowledgment(raw), from: ham("NJ7P") };
        assert_eq!(nj7p_sends.try_recv().expect("an ack").to_vec(), ack.frame().to_vec(&[]));
        assert!(nj7p_sends.try_recv().is_err());
    }

    nj7p.route_frame(VHF, &lost);
    assert!(heard.try_arngll().is_none());
    let sent = nj7p_sends.try_recv().expect("a beacon request");
    let (asks, _) = FrameInfo::parse(&sent).unwrap();
    assert_eq!(asks.frame_type(), FrameType::MacCommand, "never taken, so not acknowledged");
    assert!(nj7p_sends.try_recv().is_err());
}

#[test]
fn a_secured_relay_sends_on_what_it_cannot_open_changing_the_direction_bit_alone() {
    use protocol::arngll::{Direction, FrameInfo, FrameType, KeyId, MicLen, Security};
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _mgmt, sends) = secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let request = protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: None }.encode();
    let beacon =
        protocol::arngll::beacon::Beacon { protocol: 1, params: Vec::new(), nonce: None }.encode();
    let through = |to, frame_type| {
        FrameInfo::data(to, ham("KZ2X"), Some((ham("NJ7P"), Direction::Inbound)))
            .as_type(frame_type)
    };
    let sealed = |frame: FrameInfo| {
        frame.with_security(Some(Security::authenticated(KeyId::Pair, 7, MicLen::Octets4)))
    };
    let mut encrypted = sealed(through(ham("W1AW"), FrameType::Data)).to_vec(b"hidden");
    let scf = 14;
    encrypted[scf] |= 0x80;
    for came in [
        through(ham("W1AW"), FrameType::MacCommand).to_vec(&request),
        through(HamAddr::BROADCAST, FrameType::MacCommand).to_vec(&request),
        through(ham("N7LEM"), FrameType::Beacon).to_vec(&beacon),
        through(ham("N7LEM"), FrameType::Data).to_vec(b"hello"),
        sealed(through(ham("W1AW"), FrameType::Beacon)).to_vec(&beacon),
        sealed(through(ham("N7LEM"), FrameType::Data)).to_vec(b"hello"),
        encrypted,
    ] {
        nj7p.route_frame(VHF, &came);
        let mut onward = came.clone();
        onward[1] |= 0x08;
        assert_ne!(onward, came);
        assert_eq!(sends.try_recv().unwrap().to_vec(), onward);
        assert!(sends.try_recv().is_err());
    }
}

#[test]
fn a_secured_relay_that_a_frame_is_for_opens_it_and_asks_its_source_directly() {
    use protocol::arngll::relay::{Ack, acknowledgment, sent_on};
    use protocol::arngll::{Direction, FrameInfo, FrameType};
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "NJ7P");
    let heard = arngll_heard_by(&nj7p, "NJ7P");
    let mac = n7lem.mac(VHF).unwrap();
    let to_nj7p =
        FrameInfo::data(ham("NJ7P"), ham("N7LEM"), Some((ham("NJ7P"), Direction::Inbound)))
            .with_ack_requested(true);
    let sends = |raw: &[u8]| {
        nj7p.route_frame(VHF, raw);
        assert_eq!(nj7p_sends.try_recv().expect("sent on").to_vec(), sent_on(raw));
        let next = nj7p_sends.try_recv().expect("an answer");
        assert!(nj7p_sends.try_recv().is_err());
        next
    };

    let request = sends(&mac.arngll_frame(&to_nj7p, b"first").unwrap());
    let (asks, _) = FrameInfo::parse(&request).unwrap();
    assert_eq!((asks.frame_type(), asks.relay()), (FrameType::MacCommand, None));
    n7lem.route_frame(VHF, &request);
    let (beacon, says) = mac.beacons().due(Instant::now(), None).expect("the answer");
    nj7p.route_frame(VHF, &mac.arngll_frame(&beacon, &says).unwrap());

    let second = mac.arngll_frame(&to_nj7p, b"second").unwrap();
    let ack = Ack { acs: acknowledgment(&sent_on(&second)), from: ham("NJ7P") };
    assert_eq!(sends(&second).to_vec(), ack.frame().to_vec(&[]));
    assert_eq!(heard.try_arngll().expect("heard").payload, Bytes::from_static(b"second"));
}

#[test]
fn on_an_fx25_port_a_station_is_asked_for_a_beacon_in_hdlc() {
    let dir = tempfile::tempdir().unwrap();
    let key = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
    let security = crate::config::ArngllSecurity::keyless(dir.path().join("nj7p.counter"));
    let fx25 = mode(Modulation::G3ruh9600, Framing::Fx25);
    let port = crate::config::PortConfig {
        medium: crate::config::Medium::Radio(fx25),
        ..crate::config::PortConfig::for_tests("vhf")
    };
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        handle_secured_on(port, security.sharing("N7LEM", key), "NJ7P");
    let (n7lem, _n7lem_mgmt, _n7lem_sends) =
        secured_handle(&dir.path().join("n7lem.counter"), "N7LEM", "NJ7P");
    let to_nj7p = protocol::arngll::FrameInfo::data(ham("NJ7P"), ham("N7LEM"), None);
    let first = n7lem.mac(VHF).unwrap().arngll_frame(&to_nj7p, b"first").unwrap();

    nj7p.route_frame(VHF, &first);
    let asked = nj7p_sends.try_recv().expect("a beacon request");
    let (request, _) = protocol::arngll::FrameInfo::parse(&asked).unwrap();
    assert_eq!(request.frame_type(), protocol::arngll::FrameType::MacCommand);
    assert_eq!(asked.mode, Some(mode(Modulation::G3ruh9600, Framing::Hdlc)));
}

#[test]
fn a_station_that_hears_its_own_frame_from_the_relay_asks_nobody() {
    use protocol::arngll::{Direction, FrameInfo};
    let dir = tempfile::tempdir().unwrap();
    let key = protocol::arngll::security::Key::new(*b"the index key #1");
    let security = crate::config::ArngllSecurity::keyless(dir.path().join("n7lem.counter"));
    let (n7lem, _mgmt, sends) = handle_secured_by(security.sending_by(1, key), "N7LEM");
    let to_all =
        FrameInfo::data(HamAddr::BROADCAST, ham("N7LEM"), Some((ham("W1AW"), Direction::Inbound)));
    let cq = n7lem.mac(VHF).unwrap().arngll_frame(&to_all, b"cq").unwrap();
    n7lem.route_frame(VHF, &protocol::arngll::relay::sent_on(&cq));
    assert!(sends.try_recv().is_err());
}

#[test]
fn a_beacon_answering_a_station_goes_to_it_sealed_and_its_frames_are_heard_again() {
    let dir = tempfile::tempdir().unwrap();
    let (nj7p, _nj7p_mgmt, nj7p_sends) =
        secured_handle(&dir.path().join("nj7p.counter"), "NJ7P", "N7LEM");
    let n7lem_counter = dir.path().join("n7lem.counter");
    let to_nj7p = protocol::arngll::FrameInfo::data(ham("NJ7P"), ham("N7LEM"), None);

    let (n7lem, _n7lem_mgmt, _n7lem_sends) = secured_handle(&n7lem_counter, "N7LEM", "NJ7P");
    finds((&nj7p, &nj7p_sends), &n7lem, &to_nj7p);
    for _ in 0..10 {
        let early = n7lem.mac(VHF).unwrap().arngll_frame(&to_nj7p, b"early").unwrap();
        nj7p.route_frame(VHF, &early);
    }
    std::fs::remove_file(&n7lem_counter).unwrap();
    let (n7lem, _n7lem_mgmt, _n7lem_sends) = secured_handle(&n7lem_counter, "N7LEM", "NJ7P");
    let mac = n7lem.mac(VHF).unwrap();
    nj7p.route_frame(VHF, &mac.arngll_frame(&to_nj7p, b"stale").unwrap());
    let asked = nj7p_sends.try_recv().expect("a beacon request");

    n7lem.route_frame(VHF, &asked);
    let (beacon, says) = mac.beacons().due(Instant::now(), None).expect("the answer");
    assert_eq!((beacon.src(), beacon.dst()), (ham("N7LEM"), ham("NJ7P")));
    let answer = mac.arngll_frame(&beacon, &says).unwrap();
    let (sealed, _) = protocol::arngll::FrameInfo::parse(&answer).unwrap();
    assert_eq!(
        sealed.security().map(|security| security.key()),
        Some(protocol::arngll::KeyId::Pair)
    );
    nj7p.route_frame(VHF, &answer);

    let heard = arngll_heard_by(&nj7p, "NJ7P");
    nj7p.route_frame(VHF, &mac.arngll_frame(&to_nj7p, b"found").unwrap());
    let packet = heard.try_arngll().expect("heard");
    assert_eq!(packet.payload, Bytes::from_static(b"found"));
}

#[test]
fn an_ack_heard_reaches_the_sender_awaiting_it() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let us = ham("NJ7P");
    let them = ham("N7LEM");
    let sent =
        protocol::arngll::FrameInfo::data(them, us, None).with_ack_requested(true).to_vec(b"hello");
    let (info, _) = protocol::arngll::FrameInfo::parse(&sent).unwrap();
    let asked = protocol::arngll::relay::Ack::to_await(&info, &sent).unwrap();
    let mut awaited = handle.acks().expect(VHF, asked);

    handle.route_frame(VHF, &asked.frame().to_vec(&[]));
    assert_eq!(awaited.try_recv(), Ok(asked));
    assert!(port_rx.try_recv().is_err(), "an ack is answered by nothing");
}

#[test]
fn route_frame_garbage_no_panic() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    handle.route_frame(VHF, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(port_rx.try_recv().is_err(), "no output for garbage");
    assert!(handle.has_no_links());
}

#[test]
fn route_frame_unknown_port_no_panic() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    // Unknown port::Num should not panic.
    let sabm = Frame::command_u(
        id("NJ7P"),
        id("N7LEM"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    handle.route_frame(UHF, &sabm.encode());
    assert!(handle.has_no_links());
}

// -- digipeat routing properties --
// Exhaustive tests over small parameter spaces, verifying the same
// properties as docs/packetd/formal/digipeat.tla.

/// Build a two-port switch for routing tests.
fn test_two_port_handle(
    vhf_local: &str,
    vhf_aliases: &[&str],
    uhf_local: &str,
    uhf_aliases: &[&str],
) -> (
    Handle,
    crossbeam_channel::Receiver<Command>,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    crossbeam_channel::Receiver<crate::port::Leaving>,
) {
    let (vhf_tx, vhf_rx) = crossbeam_channel::unbounded();
    let (uhf_tx, uhf_rx) = crossbeam_channel::unbounded();
    let mut ports = BTreeMap::new();
    ports.insert(VHF, test_mac_with_digipeat("vhf", vhf_local, vhf_aliases, vhf_tx));
    ports.insert(UHF, test_mac_with_digipeat("uhf", uhf_local, uhf_aliases, uhf_tx));
    let (handle, mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));
    (handle, mgmt_rx, vhf_rx, uhf_rx)
}

/// For every combination of dst and 1-hop path, verify
/// RetransmittedExactly: a frame is retransmitted exactly when a hop
/// of ours was repeated and the frame is not for us.
#[test]
fn routing_properties_one_hop() {
    let (handle, _mgmt_rx, vhf_rx, uhf_rx) = test_two_port_handle("NJ7P", &["RELAY"], "VK3XX", &[]);

    let all_ids = ["NJ7P", "RELAY", "VK3XX", "OTHER"];

    for dst_name in &all_ids {
        for digi_name in &all_ids {
            check_one_hop(&handle, &vhf_rx, &uhf_rx, dst_name, digi_name);
        }
    }
}

fn check_one_hop(
    handle: &Handle,
    vhf_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
    uhf_rx: &crossbeam_channel::Receiver<crate::port::Leaving>,
    dst_name: &str,
    digi_name: &str,
) {
    let dst = id(dst_name);
    let digi = id(digi_name);

    // Build a UI frame with one digipeater hop.
    let frame = Frame::command_u(
        dst,
        id("N7LEM"),
        Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
        urf_protocol::ax25::Poll::NoPoll,
    )
    .with_digipeaters(&[digi]);
    let raw = frame.encode();

    // Drain channels before routing.
    while vhf_rx.try_recv().is_ok() {}

    handle.route_frame(VHF, &raw);

    assert!(uhf_rx.is_empty(), "dst={dst_name} digi={digi_name}: sent on UHF");
    let transmitted = vhf_rx.try_recv().is_ok();
    let dst_is_ours = ["NJ7P", "RELAY"].contains(&dst_name);
    let digi_is_ours = ["NJ7P", "RELAY"].contains(&digi_name);

    // After routing a UI frame (not SABM), "delivered" means
    // the switch called dispatch_to_link.  For UI frames to
    // a known dst with complete path, a link would be created.
    // We check the transmit/link properties instead.

    if digi_is_ours {
        // We consumed the hop.  Path is now complete (1 hop, marked).
        if dst_is_ours {
            // RetransmittedExactly: dst=us + path_complete => no retransmit.
            assert!(
                !transmitted,
                "dst={dst_name} digi={digi_name}: should not retransmit \
                     when dst is us and path complete"
            );
        } else {
            // Digipeated for someone else: must retransmit.
            assert!(
                transmitted,
                "dst={dst_name} digi={digi_name}: should retransmit \
                     digipeated frame not addressed to us"
            );
        }
    } else {
        // Digi hop not ours.  No digipeat.
        // Frame might still be "for us" if dst matches and path
        // is already complete (h_bit starts false, so path not complete).
        assert!(
            !transmitted,
            "dst={dst_name} digi={digi_name}: should not transmit \
                 when digi hop is not ours"
        );
    }
}

#[test]
fn a_frame_through_an_address_that_only_another_port_holds_is_not_repeated() {
    let (handle, _mgmt_rx, vhf_rx, uhf_rx) = test_two_port_handle("NJ7P", &[], "VK3XX", &[]);
    for hops in [&["VK3XX"][..], &["VK3XX", "NJ7P"]] {
        let frame = Frame::command_u(
            id("OTHER"),
            id("N7LEM"),
            Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
            urf_protocol::ax25::Poll::NoPoll,
        )
        .with_digipeaters(&test_ids(hops));

        handle.route_frame(VHF, &frame.encode());

        assert!(vhf_rx.is_empty(), "{hops:?}");
        assert!(uhf_rx.is_empty(), "{hops:?}");
    }
}

#[test]
fn a_port_that_repeats_its_own_hop_repeats_the_hops_of_other_ports_that_follow_it() {
    let (handle, _mgmt_rx, vhf_rx, uhf_rx) = test_two_port_handle("NJ7P", &[], "VK3XX", &[]);
    let frame = Frame::command_u(
        id("OTHER"),
        id("N7LEM"),
        Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
        urf_protocol::ax25::Poll::NoPoll,
    )
    .with_digipeaters(&[id("NJ7P"), id("VK3XX")]);
    let raw = frame.encode();

    handle.route_frame(VHF, &raw);

    let mut expected = raw.to_vec();
    expected[20] |= 0x80;
    expected[27] |= 0x80;
    assert_eq!(vhf_rx.try_recv().map(|b| b.to_vec()), Ok(expected));
    assert!(uhf_rx.is_empty());
}

#[test]
fn a_port_repeats_only_the_frames_its_digipeat_setting_allows() {
    use crate::config::Digipeat;

    let via_relay = |frame: Frame| frame.with_digipeaters(&[id("RELAY")]).encode();
    let ui =
        via_relay(Frame::ui(id("VK3XX"), id("N7LEM"), &[], urf_protocol::ax25::Pid::NoLayer3, b""));
    let sabm = via_relay(Frame::command_u(
        id("VK3XX"),
        id("N7LEM"),
        Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    ));
    for (digipeat, kind, raw, repeated) in [
        (Digipeat::Off, "UI", &ui, false),
        (Digipeat::UiOnly, "UI", &ui, true),
        (Digipeat::UiOnly, "SABM", &sabm, false),
        (Digipeat::On, "SABM", &sabm, true),
    ] {
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mac = port::Mac::for_tests("vhf", id("NJ7P"), port_tx)
            .with_digipeat(vec![id("RELAY")])
            .with_digipeating(digipeat);
        let ports = BTreeMap::from([(VHF, Arc::new(mac))]);
        let (handle, _mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));

        handle.route_frame(VHF, raw);

        let mut expected = raw.to_vec();
        expected[20] |= 0x80;
        let want =
            if repeated { Ok(expected) } else { Err(crossbeam_channel::TryRecvError::Empty) };
        assert_eq!(
            port_rx.try_recv().map(|b| b.to_vec()),
            want,
            "{kind} on a port set to {digipeat}"
        );
    }
}

#[test]
fn an_owner_is_named_in_lowercase_for_logs_and_metrics() {
    assert_eq!(Owner::Netrom.name(), "netrom");
    assert_eq!(Owner::Rose.to_string(), "rose");
}

// --- ROSE user access ---

struct Users(crossbeam_channel::Receiver<FromLink>);

impl Users {
    fn try_recv(&self) -> Result<UserLink, crossbeam_channel::TryRecvError> {
        self.0.try_recv().map(|from_link| match from_link {
            FromLink::User(user) => *user,
            other => panic!("a user's link, not {other:?}"),
        })
    }
}

fn taking_users(handle: Handle) -> (Handle, Users) {
    let tap = Tap::default();
    let users = Users(tap.open());
    let handle = handle.with_taps(Taps([(Owner::Rose, tap)].into()));
    (handle.with_rose_users(Some(RoseUsers { link_resets: true })), users)
}

/// NJ7P, a ROSE switch on one port repeating as `setting` says: the
/// handle, management's commands, what the port sends, and where the
/// users' links a ROSE thread takes go.
fn rose_switch(
    setting: crate::config::Digipeat,
) -> (
    Handle,
    crossbeam_channel::Receiver<Command>,
    crossbeam_channel::Receiver<crate::port::Leaving>,
    Users,
) {
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = port::Mac::for_tests("vhf", id("NJ7P"), port_tx)
        .with_hamaddrs(&[ham("NJ7P")])
        .with_digipeating(setting);
    mac.also_runs(Owner::Rose);
    let (handle, mgmt_rx) =
        Handle::new(Arc::new(BTreeMap::from([(VHF, Arc::new(mac))])), id("NJ7P"));
    let (handle, users) = taking_users(handle);
    (handle, mgmt_rx, port_rx, users)
}

fn test_ids(calls: &[&str]) -> Vec<station::Id> {
    calls.iter().map(|call| id(call)).collect()
}

/// A SABM from W1AW to VE7APU through `via`.
fn user_sabm(via: &[&str]) -> Frame {
    Frame::command_u(id("VE7APU"), id("W1AW"), Unnumbered::Sabm, urf_protocol::ax25::Poll::Poll)
        .with_digipeaters(&test_ids(via))
}

/// W1AW's link to VE7APU, as the switch keys it.
const USER_KEY: fn() -> LinkKey = || LinkKey::between(VHF, "W1AW", "VE7APU");

fn rose_address(digits: &str) -> urf::rose::Address {
    digits.parse().expect("an address")
}

/// The link management was asked to build.
fn born(mgmt_rx: &crossbeam_channel::Receiver<Command>) -> Born {
    loop {
        match mgmt_rx.try_recv() {
            Ok(Command::NewLink(born)) => return born,
            Ok(Command::LinkDown { .. }) => {}
            other => panic!("expected a NewLink, got {other:?}"),
        }
    }
}

/// A SABM whose next hop is ours with an address after it is answered
/// as its destination, never repeated: the link's frames go back as
/// though from VE7APU through every hop the user named, and the
/// user's link goes to ROSE with the call it asks for (W2VY, The ROSE
/// X.25 Packet Switch, Addressing; digipeat.tla's TakenExactly and
/// HopsBeforeAnAddressAreNotRepeated).
#[test]
fn a_sabm_through_our_hop_to_an_address_is_answered_as_its_destination() {
    let (handle, mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "3020", "617385"]).encode());

    assert!(port_rx.try_recv().is_err(), "nothing repeated");
    let born = born(&mgmt_rx);
    assert_eq!(born.key, USER_KEY());
    assert_eq!(
        born.origin,
        Origin {
            route: Route::along(test_ids(&["617385", "3020", "NJ7P"]), vec![]),
            opened: Opened::Access
        }
    );
    assert!(matches!(*born.served, Served::Session(..)));
    let user = users_rx.try_recv().expect("the user's link goes to ROSE");
    assert_eq!(user.key, USER_KEY());
    assert_eq!(user.access.address(rose_address("3100555001")), rose_address("3020617385"));
    assert_eq!((user.access.digis, user.digis), (vec![], vec![]));
}

/// A user's link is answered whatever the port's digipeat setting:
/// it is not a repeat.
#[test]
fn a_users_link_is_answered_whatever_the_ports_digipeat_setting() {
    let (handle, mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::Off);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "201478"]).encode());

    assert!(port_rx.try_recv().is_err(), "nothing sent but by the link");
    assert_eq!(born(&mgmt_rx).key, USER_KEY());
    let user = users_rx.try_recv().expect("the user's link goes to ROSE");
    assert_eq!(user.access.address(rose_address("3100555001")), rose_address("3100201478"));
}

#[test]
fn with_no_rose_node_a_frame_through_our_hop_to_an_address_is_repeated_and_not_a_users_link() {
    let (handle, _mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    handle.mac(VHF).expect("vhf").stops_running(Owner::Rose);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "201478"]).encode());

    assert!(users_rx.try_recv().is_err());
    let sent = Frame::parse(&port_rx.try_recv().expect("the frame, repeated")).unwrap();
    let hops: Vec<_> = sent.path().hops().collect();
    assert_eq!(hops, [(id("NJ7P"), true), (id("201478"), false)]);
}

/// The digipeaters on the user's side come back reversed and still
/// to repeat; those after the address are the called side's.
#[test]
fn the_users_own_digipeaters_are_ahead_of_its_links_frames() {
    let (handle, mgmt_rx, _port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    let mut sabm = user_sabm(&["W1XX", "NJ7P", "201478", "VE7XX"]);
    let mut addressed = urf::ax25::codec::Addressed::parse(&sabm.encode()).unwrap();
    addressed.digipeat(&[id("W1XX")]);
    sabm = Frame::parse(&addressed.encode()).unwrap();
    handle.route_frame(VHF, &sabm.encode());

    assert_eq!(
        born(&mgmt_rx).origin,
        Origin {
            route: Route::along(test_ids(&["VE7XX", "201478", "NJ7P"]), test_ids(&["W1XX"])),
            opened: Opened::Access
        }
    );
    let user = users_rx.try_recv().expect("the user's link goes to ROSE");
    assert_eq!(user.digis, test_ids(&["W1XX"]));
    assert_eq!(user.access.digis, test_ids(&["VE7XX"]));
}

/// With nothing taking users' links, the node does no user access,
/// and the frame is repeated as any other.
#[test]
fn with_nobody_taking_users_links_the_frame_is_repeated() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "201478"]).encode());

    let repeated = Frame::parse(&port_rx.try_recv().expect("repeated")).unwrap();
    assert_eq!(
        repeated.path().hops().collect::<Vec<_>>(),
        vec![(id("NJ7P"), true), (id("201478"), false)]
    );
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

/// Digits after our hop that are no address are still the user's
/// call, refused: DM, from VE7APU through the user's path.
#[test]
fn fields_that_are_no_address_are_refused_along_the_users_path() {
    let (handle, mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "12"]).encode());

    let mut dm = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Dm, Final::Final);
    dm.along(&[(id("12"), true), (id("NJ7P"), true)]);
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap(), dm);
    assert!(mgmt_rx.try_recv().is_err(), "no link");
    assert!(users_rx.try_recv().is_err(), "nothing for ROSE");
}

/// A UI frame through our hop to an address is taken, as the model
/// has it: neither repeated nor made a link.
#[test]
fn a_ui_frame_to_an_address_is_neither_repeated_nor_a_link() {
    let (handle, mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    let ui = Frame::ui(
        id("VE7APU"),
        id("W1AW"),
        &test_ids(&["NJ7P", "201478"]),
        urf_protocol::ax25::Pid::NoLayer3,
        b"hi",
    );
    handle.route_frame(VHF, &ui.encode());

    assert!(port_rx.try_recv().is_err(), "not repeated");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
    assert!(users_rx.try_recv().is_err(), "nothing for ROSE");
}

/// What the user sends on its link after the SABM comes the same way,
/// and reaches the link.
#[test]
fn the_users_later_frames_reach_its_link() {
    let (handle, mgmt_rx, _port_rx, _users_rx) = rose_switch(crate::config::Digipeat::On);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "201478"]).encode());
    let born = born(&mgmt_rx);
    let _sabm = born.inbox.frames.try_recv().expect("the SABM, queued");

    let disc = Frame::command_u(
        id("VE7APU"),
        id("W1AW"),
        Unnumbered::Disc,
        urf_protocol::ax25::Poll::Poll,
    )
    .with_digipeaters(&test_ids(&["NJ7P", "201478"]));
    handle.route_frame(VHF, &disc.encode());
    assert_eq!(born.inbox.frames.try_recv().map(|frame| frame.encode()), Ok(disc.encode()));
}

#[test]
fn a_users_test_command_is_answered_along_the_path_its_links_frames_take() {
    let (handle, mgmt_rx, port_rx, _users_rx) = rose_switch(crate::config::Digipeat::On);
    let path = [("W1XX", true), ("NJ7P", false), ("201478", false)];
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", &path);
    handle.route_frame(VHF, &sabm.encode());
    let _born = born(&mgmt_rx);

    let test = command_along(Unnumbered::Test, "W1AW", "VE7APU", &path)
        .with_info(Bytes::from_static(b"loop"));
    handle.route_frame(VHF, &test.encode());

    let mut answer = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Test, Final::Final)
        .with_info(Bytes::from_static(b"loop"));
    answer.along(&marked(&[("201478", true), ("NJ7P", true), ("W1XX", false)]));
    let sent = Frame::parse(&port_rx.try_recv().expect("the TEST response")).unwrap();
    assert_eq!(sent, answer);
    assert!(port_rx.try_recv().is_err(), "and nothing else");
}

#[test]
fn a_users_frame_of_any_pid_goes_to_the_session_rose_has_of_its_link() {
    let (handle, mgmt_rx, _port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    let via = ["NJ7P", "201478"];
    handle.route_frame(VHF, &user_sabm(&via).encode());
    let mut session = users_rx.try_recv().expect("the user's link goes to ROSE").session;
    let now = Instant::now();
    let mut link = crate::link_thread::LinkThread::build(born(&mgmt_rx), handle.clone(), now);
    let zero = urf_protocol::seq::Seq::zero(Modulus::Mod8);
    let netrom = Frame::command_i(
        id("VE7APU"),
        id("W1AW"),
        zero,
        zero,
        urf_protocol::ax25::Poll::NoPoll,
        urf_protocol::ax25::Pid::NetRom,
        Bytes::from_static(b"nodes"),
    )
    .with_digipeaters(&test_ids(&via));
    handle.route_frame(VHF, &netrom.encode());
    while let Some(woke) = link.poll() {
        assert!(link.step(woke, now));
    }

    assert!(matches!(session.try_recv(), Some(session::Received::Connected(_))));
    let nodes = Bytes::from_static(b"nodes");
    let pid = urf_protocol::ax25::Pid::NetRom;
    assert_eq!(session.try_recv(), Some(session::Received::Data { pid, data: nodes }));
}

#[test]
fn a_users_link_starts_over_at_a_gap_unless_user_link_resets_is_off() {
    for link_resets in [true, false] {
        let (handle, mgmt_rx, _port_rx, _users) = rose_switch(crate::config::Digipeat::On);
        let handle = handle.with_rose_users(Some(RoseUsers { link_resets }));
        handle.route_frame(VHF, &user_sabm(&["NJ7P", "201478"]).encode());
        let calling = born(&mgmt_rx);
        let _called = handle
            .place_for_user(VHF, id("N7LEM"), id("NJ7P"), Route::through(vec![]))
            .expect("a link to the user");
        let called = born(&mgmt_rx);
        for user in [calling, called] {
            let Served::Session(attachment, _) = *user.served else {
                panic!("a session on the user's link");
            };
            assert_eq!(attachment.carries().resets_at_a_gap(), link_resets);
        }
    }
}

/// digipeat.tla's rules for a ROSE switch, over every path of three
/// hops from our ids, another station's and an address field, each
/// port repeating: a frame is taken as a user's link exactly when the
/// run of our hops next in line starts at one of the hearing port's and
/// ends at one with an address after it (TakenExactly), and no hop of
/// ours with an address after it is ever repeated
/// (HopsBeforeAnAddressAreNotRepeated).
#[test]
fn routing_properties_of_user_access() {
    let (handle, _mgmt_rx, vhf_rx, uhf_rx) = test_two_port_handle("NJ7P", &["RELAY"], "VK3XX", &[]);
    for port in [VHF, UHF] {
        handle.mac(port).expect("a port").also_runs(Owner::Rose);
    }
    let (handle, users_rx) = taking_users(handle);
    let names = ["NJ7P", "RELAY", "VK3XX", "OTHER", "201478"];
    for path in three_hop_paths(&names) {
        handle.route_frame(VHF, &user_sabm(&path).encode());
        let run = path.iter().take_while(|name| ours(name)).count();
        let taken = path[0] != "VK3XX"
            && (0..run).any(|j| path.get(j + 1).is_some_and(|next| digits(next)));
        assert_eq!(users_rx.try_recv().is_ok(), taken, "{path:?}: taken as a user's link");
        for sent in vhf_rx.try_iter().chain(uhf_rx.try_iter()) {
            check_no_repeated_hop_before_digits(&path, &sent);
        }
        handle.remove_link(&USER_KEY());
    }
}

fn three_hop_paths<'a>(names: &[&'a str]) -> Vec<[&'a str; 3]> {
    names
        .iter()
        .flat_map(|&a| names.iter().flat_map(move |&b| names.iter().map(move |&c| [a, b, c])))
        .collect()
}

fn ours(name: &str) -> bool {
    ["NJ7P", "RELAY", "VK3XX"].contains(&name)
}

fn digits(name: &str) -> bool {
    name == "201478"
}

fn check_no_repeated_hop_before_digits(path: &[&str; 3], sent: &[u8]) {
    let hops: Vec<(station::Id, bool)> = Frame::parse(sent).unwrap().path().hops().collect();
    for pair in hops.windows(2) {
        let (hop, repeated) = pair[0];
        assert!(
            !(repeated && ours(&hop.to_string()) && digits(&pair[1].0.to_string())),
            "{path:?}: our hop before an address was repeated"
        );
    }
}

fn n_n_hops(via: &str) -> Vec<(station::Id, bool)> {
    via.split(',')
        .filter(|hop| !hop.is_empty())
        .map(|hop| match hop.strip_suffix('*') {
            Some(hop) => (id(hop), true),
            None => (id(hop), false),
        })
        .collect()
}

fn aprs_ui(via: &str, info: &[u8]) -> Bytes {
    let mut frame =
        Frame::ui(id("APRS"), id("N7LEM"), &[], urf_protocol::ax25::Pid::NoLayer3, info);
    frame.along(&n_n_hops(via));
    frame.encode()
}

fn sent_via(rx: &crossbeam_channel::Receiver<crate::port::Leaving>) -> Option<String> {
    let raw = rx.try_recv().ok()?;
    let frame = urf::ax25::codec::Addressed::parse(&raw).unwrap();
    let hops: Vec<String> = frame
        .path()
        .hops()
        .map(|(id, repeated)| format!("{id}{}", if repeated { "*" } else { "" }))
        .collect();
    Some(hops.join(","))
}

struct AprsDigipeater {
    handle: Handle,
    vhf: crossbeam_channel::Receiver<crate::port::Leaving>,
    uhf: crossbeam_channel::Receiver<crate::port::Leaving>,
}

fn aprs_digipeater(setting: crate::config::Digipeat, exact: &[&str]) -> AprsDigipeater {
    use protocol::ax25::n_n::{Alias, Kind};
    let (vhf_tx, vhf) = crossbeam_channel::unbounded();
    let (uhf_tx, uhf) = crossbeam_channel::unbounded();
    let vhf_mac = port::Mac::for_tests("vhf", id("VK3XX-1"), vhf_tx)
        .with_digipeat(test_ids(exact))
        .with_digipeating(setting)
        .with_n_n(vec![
            Alias::new("WIDE", 2, Kind::Trace).unwrap(),
            Alias::new("TEMP", 2, Kind::Flood).unwrap(),
        ]);
    let uhf_mac = port::Mac::for_tests("uhf", id("VK3XX-2"), uhf_tx);
    let ports = BTreeMap::from([(VHF, Arc::new(vhf_mac)), (UHF, Arc::new(uhf_mac))]);
    let (handle, _mgmt_rx) = Handle::new(Arc::new(ports), id("VK3XX"));
    AprsDigipeater { handle, vhf, uhf }
}

#[test]
fn a_ui_frame_through_a_trace_alias_is_repeated_with_the_ports_callsign_before_it() {
    let digi = aprs_digipeater(crate::config::Digipeat::On, &[]);
    let now = Instant::now();

    digi.handle.route_frame_at(VHF, &aprs_ui("WIDE2-2", b"!position"), None, now);

    assert_eq!(
        digi.vhf.try_recv().map(|b| b.to_vec()),
        Ok(aprs_ui("VK3XX-1*,WIDE2-1", b"!position").to_vec())
    );
    assert_eq!(sent_via(&digi.uhf), None);

    digi.handle.route_frame_at(VHF, &aprs_ui("W1AW*,WIDE2-1", b"!other"), None, now);
    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("W1AW*,VK3XX-1*,WIDE2*"));
}

#[test]
fn a_ui_frame_through_a_flood_alias_is_repeated_counted_down() {
    let digi = aprs_digipeater(crate::config::Digipeat::On, &[]);
    let now = Instant::now();

    digi.handle.route_frame_at(VHF, &aprs_ui("TEMP2-2", b"!position"), None, now);
    digi.handle.route_frame_at(VHF, &aprs_ui("TEMP2-1", b"!other"), None, now);

    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("TEMP2-1"));
    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("TEMP2*"));
    assert_eq!(sent_via(&digi.vhf), None);
}

#[test]
fn only_a_ui_frame_on_a_port_repeating_ui_frames_passes_an_n_n_alias() {
    use crate::config::Digipeat;
    let sabm =
        Frame::command_u(id("APRS"), id("N7LEM"), Unnumbered::Sabm, urf_protocol::ax25::Poll::Poll)
            .with_digipeaters(&[id("WIDE2-2")])
            .encode();
    let ui = aprs_ui("WIDE2-2", b"!position");
    for (setting, raw, kind, want) in [
        (Digipeat::On, &sabm, "SABM", None),
        (Digipeat::Off, &ui, "UI", None),
        (Digipeat::UiOnly, &ui, "UI", Some("VK3XX-1*,WIDE2-1")),
    ] {
        let digi = aprs_digipeater(setting, &[]);
        digi.handle.route_frame_at(VHF, raw, None, Instant::now());
        assert_eq!(sent_via(&digi.vhf).as_deref(), want, "{kind} on a port set to {setting}");
    }
}

#[test]
fn an_exact_alias_is_repeated_before_an_n_n_alias_is_tried() {
    let digi = aprs_digipeater(crate::config::Digipeat::On, &["WIDE1-1"]);

    digi.handle.route_frame_at(
        VHF,
        &aprs_ui("WIDE1-1,WIDE2-2", b"!position"),
        None,
        Instant::now(),
    );

    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("WIDE1-1*,WIDE2-2"));
}

#[test]
fn a_hop_of_ours_after_an_n_n_hop_is_left_unrepeated_unless_the_port_preempts() {
    use protocol::ax25::preempt::Preempt;
    for (preempt, want) in [
        (None, "VK3XX-1*,WIDE1*,VK3XX-1"),
        (Some(Preempt::Mark), "WIDE1-1*,VK3XX-1*"),
        (Some(Preempt::Drop), "VK3XX-1*"),
    ] {
        let digi = aprs_digipeater_preempting(preempt);
        digi.handle.route_frame_at(
            VHF,
            &aprs_ui("WIDE1-1,VK3XX-1", b"!position"),
            None,
            Instant::now(),
        );
        assert_eq!(sent_via(&digi.vhf).as_deref(), Some(want), "{preempt:?}");
    }
}

#[test]
fn a_preempting_port_passes_an_n_n_hop_with_none_of_ours_after_it() {
    use protocol::ax25::preempt::Preempt;
    for preempt in [Preempt::Mark, Preempt::Drop] {
        let digi = aprs_digipeater_preempting(Some(preempt));
        digi.handle.route_frame_at(
            VHF,
            &aprs_ui("WIDE1-1,WIDE2-2", b"!position"),
            None,
            Instant::now(),
        );
        assert_eq!(sent_via(&digi.vhf).as_deref(), Some("VK3XX-1*,WIDE1*,WIDE2-2"), "{preempt:?}");
    }
}

fn aprs_digipeater_preempting(preempt: Option<protocol::ax25::preempt::Preempt>) -> AprsDigipeater {
    use protocol::ax25::n_n::{Alias, Kind};
    let (vhf_tx, vhf) = crossbeam_channel::unbounded();
    let (uhf_tx, uhf) = crossbeam_channel::unbounded();
    let vhf_mac = port::Mac::for_tests("vhf", id("VK3XX-1"), vhf_tx)
        .with_n_n(vec![Alias::new("WIDE", 2, Kind::Trace).unwrap()])
        .with_preempt(preempt);
    let uhf_mac = port::Mac::for_tests("uhf", id("VK3XX-2"), uhf_tx);
    let ports = BTreeMap::from([(VHF, Arc::new(vhf_mac)), (UHF, Arc::new(uhf_mac))]);
    let (handle, _mgmt_rx) = Handle::new(Arc::new(ports), id("VK3XX"));
    AprsDigipeater { handle, vhf, uhf }
}

#[test]
fn a_copy_of_a_frame_passed_by_an_n_n_alias_is_not_repeated_for_thirty_seconds() {
    let digi = aprs_digipeater(crate::config::Digipeat::On, &[]);
    let heard = Instant::now();
    let at = |secs| heard + Duration::from_secs(secs);

    digi.handle.route_frame_at(VHF, &aprs_ui("WIDE2-2", b"!position"), None, at(0));
    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("VK3XX-1*,WIDE2-1"));

    digi.handle.route_frame_at(VHF, &aprs_ui("W1AW*,WIDE2-1", b"!position"), None, at(20));
    assert_eq!(sent_via(&digi.vhf), None, "a copy from W1AW");

    digi.handle.route_frame_at(VHF, &aprs_ui("W1AW*,WIDE2-1", b"!moved"), None, at(20));
    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("W1AW*,VK3XX-1*,WIDE2*"), "another frame");

    digi.handle.route_frame_at(VHF, &aprs_ui("TEMP2-2", b"!position"), None, at(29));
    assert_eq!(sent_via(&digi.vhf), None, "a copy by another alias");

    digi.handle.route_frame_at(VHF, &aprs_ui("WIDE2-2", b"!position"), None, at(30));
    assert_eq!(
        sent_via(&digi.vhf).as_deref(),
        Some("VK3XX-1*,WIDE2-1"),
        "thirty seconds after it was repeated"
    );
}

#[test]
fn a_frame_repeated_by_an_exact_alias_is_not_held_back_as_a_copy() {
    let digi = aprs_digipeater(crate::config::Digipeat::On, &["RELAY"]);
    let now = Instant::now();

    digi.handle.route_frame_at(VHF, &aprs_ui("WIDE2-2", b"!position"), None, now);
    digi.handle.route_frame_at(VHF, &aprs_ui("RELAY", b"!position"), None, now);

    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("VK3XX-1*,WIDE2-1"));
    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("RELAY*"));
}

#[test]
fn a_ui_frame_passed_by_an_n_n_alias_is_heard_by_the_path_it_came_with() {
    let digi = aprs_digipeater(crate::config::Digipeat::On, &[]);
    let mut watching = digi.handle.monitor().subscribe(crate::monitor::Filter::every_frame());

    digi.handle.route_frame_at(VHF, &aprs_ui("W1AW*,WIDE2-1", b"!position"), None, Instant::now());

    let Some(Told::Item(crate::monitor::Event::Frame(passed))) = watching.try_recv() else {
        panic!("no frame was seen");
    };
    let urf::monitor::wire::Frame::Ax25(seen) = passed.observed.frame else {
        panic!("not AX.25");
    };
    assert_eq!((seen.frame.src, seen.frame.dst), (id("N7LEM"), id("APRS")));
    let via: Vec<station::Id> = seen.frame.via.iter().map(|hop| hop.id).collect();
    assert_eq!(via, test_ids(&["W1AW", "WIDE2-1"]));
    assert_eq!(seen.frame.pid, Some(urf_protocol::ax25::Pid::NoLayer3));
    assert_eq!(sent_via(&digi.vhf).as_deref(), Some("W1AW*,VK3XX-1*,WIDE2*"));
}

fn n_n_counted(hop: &str, room: bool) -> Option<Vec<String>> {
    let (call, left) = hop.split_once('-').unwrap_or((hop, "0"));
    let left: u8 = left.parse().ok()?;
    let (alias, n) = call.split_at(call.len() - 1);
    let n: u8 = n.parse().ok()?;
    let (hops, trace) = match alias {
        "WIDE" => (2, true),
        "TEMP" => (2, false),
        _ => return None,
    };
    if !(1..=n).contains(&left) || n > hops {
        return None;
    }
    let counted = match left - 1 {
        0 => format!("{alias}{n}*"),
        left => format!("{alias}{n}-{left}"),
    };
    Some(if trace && room { vec!["VK3XX-1*".to_string(), counted] } else { vec![counted] })
}

struct Routed {
    via: String,
    by_n_n: bool,
}

fn routed_by_digipeat_tla(
    path: &[String],
    ui: bool,
    setting: crate::config::Digipeat,
) -> Option<Routed> {
    use crate::config::Digipeat;
    let repeats = match setting {
        Digipeat::Off => false,
        Digipeat::UiOnly => ui,
        Digipeat::On => true,
    };
    let at = path.iter().position(|hop| !hop.ends_with('*'))?;
    if !repeats {
        return None;
    }
    let run = if path[at] == "RELAY" {
        path[at..].iter().take_while(|hop| ["RELAY", "VK3XX-2"].contains(&hop.as_str())).count()
    } else {
        0
    };
    let (replaced, by_n_n) = if run > 0 {
        let marked = path[at..at + run].iter().map(|hop| format!("{hop}*"));
        (marked.collect(), false)
    } else if ui {
        (n_n_counted(&path[at], path.len() < 8)?, true)
    } else {
        return None;
    };
    let via = path[..at]
        .iter()
        .cloned()
        .chain(replaced)
        .chain(path[at + run.max(1)..].iter().cloned())
        .collect::<Vec<_>>()
        .join(",");
    Some(Routed { via, by_n_n })
}

fn every_path_of_n_n_hops() -> Vec<Vec<String>> {
    let names = [
        "RELAY", "VK3XX-2", "W1AW", "WIDE1-1", "WIDE2-2", "WIDE2-1", "WIDE2", "WIDE1-2", "WIDE3-3",
        "TEMP2-2", "TEMP2-1",
    ];
    let hops: Vec<String> =
        names.iter().flat_map(|name| [name.to_string(), format!("{name}*")]).collect();
    let short = hops
        .iter()
        .map(|a| vec![a.clone()])
        .chain(hops.iter().flat_map(|a| hops.iter().map(move |b| vec![a.clone(), b.clone()])));
    short
        .flat_map(|path| {
            let full = std::iter::repeat_n("W1AW*".to_string(), 8 - path.len())
                .chain(path.iter().cloned())
                .collect();
            [path, full]
        })
        .collect()
}

fn n_n_frame(via: &str, ui: bool, info: &[u8]) -> Bytes {
    if ui {
        return aprs_ui(via, info);
    }
    let mut frame =
        Frame::command_u(id("APRS"), id("N7LEM"), Unnumbered::Sabm, urf_protocol::ax25::Poll::Poll);
    frame.along(&n_n_hops(via));
    frame.encode()
}

fn sent_by(digi: &AprsDigipeater) -> Vec<(port::Num, String)> {
    [(VHF, &digi.vhf), (UHF, &digi.uhf)]
        .into_iter()
        .flat_map(|(port, rx)| std::iter::from_fn(|| sent_via(rx)).map(move |via| (port, via)))
        .collect()
}

#[test]
fn routing_properties_of_n_n_aliases() {
    use crate::config::Digipeat;
    let paths = every_path_of_n_n_hops();
    let mut heard = 0u32;
    for setting in [Digipeat::Off, Digipeat::UiOnly, Digipeat::On] {
        check_n_n_paths(&paths, setting, &mut heard);
    }
}

fn check_n_n_paths(paths: &[Vec<String>], setting: crate::config::Digipeat, heard: &mut u32) {
    let digi = aprs_digipeater(setting, &["RELAY"]);
    let now = Instant::now();
    for path in paths {
        for ui in [true, false] {
            *heard += 1;
            let raw = n_n_frame(&path.join(","), ui, format!("!{heard}").as_bytes());
            let want = routed_by_digipeat_tla(path, ui, setting);
            let first: Vec<_> = want.iter().map(|r| (VHF, r.via.clone())).collect();
            let again: Vec<_> =
                want.iter().filter(|r| !r.by_n_n).map(|r| (VHF, r.via.clone())).collect();
            let case = format!("{path:?} ui={ui} {setting}");
            digi.handle.route_frame_at(VHF, &raw, None, now);
            assert_eq!(sent_by(&digi), first, "{case}");
            digi.handle.route_frame_at(VHF, &raw, None, now);
            assert_eq!(sent_by(&digi), again, "{case}: a second copy");
        }
    }
}

#[test]
fn a_port_repeats_nothing_until_it_is_configured_with_a_callsign_and_its_aliases() {
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let config = crate::config::PortConfig {
        switch: None,
        bound: Vec::new(),
        digipeat: crate::config::Digipeat::On,
        digipeat_n_n: Vec::new(),
        digipeat_preempt: None,
        name: port::name("vhf"),
        number: VHF,
        modem: "tw".into(),
        channel: "2m".into(),
        medium: crate::config::Medium::Radio(urf::packet::link::Mode {
            modulation: urf::packet::link::Modulation::Afsk1200,
            framing: urf::packet::link::Framing::Hdlc,
        }),
        ax25: crate::config::Ax25Params::default(),
        netrom: Some(crate::config::PortNetrom::default()),
        find_flexnet_neighbors: false,
        arngll: crate::config::PortArngll::default(),
        long_info_fields: false,
    };
    let modem_up = tokio::sync::watch::channel(true).1;
    let mac = Arc::new(
        port::Mac::from_config(&config, port::Versions::default(), modem_up, port_tx).unwrap(),
    );
    let (handle, _mgmt_rx) = Handle::with_max_links(Arc::new(BTreeMap::from([(VHF, mac)])), 4);
    handle.start_ports();
    let raw = Frame::command_u(
        id("VK3XX"),
        id("N7LEM"),
        Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3),
        urf_protocol::ax25::Poll::NoPoll,
    )
    .with_digipeaters(&[id("RELAY")])
    .encode();
    handle.route_frame(VHF, &raw);
    assert!(port_rx.try_recv().is_err(), "unconfigured, it repeats nothing");
    let identity = crate::identity::Identity {
        ports: BTreeMap::from([(
            VHF,
            crate::identity::PortIdentity { address: None, digipeat: vec![id("RELAY")] },
        )]),
        ..crate::identity::Identity::default()
    };
    handle.answer_on(VHF, identity.answers_on(VHF));
    handle.route_frame(VHF, &raw);
    assert!(port_rx.try_recv().is_err(), "an alias with no callsign repeats nothing");
    let identity = crate::identity::Identity {
        ports: BTreeMap::from([(
            VHF,
            crate::identity::PortIdentity {
                address: Some(id("N7LEM-1")),
                digipeat: vec![id("RELAY")],
            },
        )]),
        ..crate::identity::Identity::default()
    };
    handle.answer_on(VHF, identity.answers_on(VHF));
    handle.route_frame(VHF, &raw);
    let repeated = Frame::parse(&port_rx.try_recv().expect("repeated")).unwrap();
    assert!(repeated.path_complete());
}

fn bounded<const LEAST: u32, const MOST: u32>(n: u32) -> urf::packet::wire::Bounded<LEAST, MOST> {
    urf::packet::wire::Bounded::new(n).unwrap()
}

#[test]
fn a_call_is_dialed_with_the_options_it_gives() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "KZ2X-7");
    let asked = [
        Setting::Version(ax25::wire::Version::V2_0),
        Setting::Window(bounded(2)),
        Setting::N1(bounded(128)),
        Setting::N2(N2::new(4).unwrap()),
        Setting::T1(T1::new(Duration::from_secs(9)).unwrap()),
        Setting::T2(Duration::from_secs(1)),
        Setting::T3(None),
        Setting::Idle(Some(Duration::from_secs(600))),
        Setting::Compression(true),
    ];
    let _session = handle
        .dial(key, Route::through(vec![id("RELAY")]), None, &asked, IfLinked::Ride)
        .expect("a link for the call");
    let Ok(Command::NewLink(Born { key: called, origin, link_params, .. })) = mgmt_rx.try_recv()
    else {
        panic!("a link is built");
    };
    assert_eq!(called, key);
    assert_eq!(
        origin,
        Origin { route: Route::through(vec![id("RELAY")]), opened: Opened::Outbound }
    );
    let expected = NegotiatedParams::v2_0_defaults()
        .with_max_info_len(NonZeroU16::new(128).unwrap())
        .with_max_retries(NonZeroU8::new(4).unwrap())
        .with_ack_timeout(Duration::from_secs(9))
        .with_resp_delay(Duration::from_secs(1))
        .with_idle_timeout(None)
        .offering_compression(true);
    assert_eq!(link_params.params, expected);
    assert_eq!(link_params.window, Window::new(2));
    assert_eq!(link_params.version, protocol::ax25::Version::V20);
    assert_eq!(link_params.kill_timeout, Some(Duration::from_secs(600)));
}

#[test]
fn a_call_asks_for_no_longer_an_i_field_than_its_port_carries() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let asked = [Setting::N1(bounded(2048))];
    let _session = handle
        .dial(
            LinkKey::between(VHF, "W1AW", "KZ2X-7"),
            Route::through(vec![]),
            None,
            &asked,
            IfLinked::Ride,
        )
        .unwrap();
    let Ok(Command::NewLink(Born { link_params, .. })) = mgmt_rx.try_recv() else {
        panic!("a link is built");
    };
    assert_eq!(link_params.params.max_info_len().get(), 256);
}

#[test]
fn a_text_call_to_a_station_a_link_reaches_is_handed_to_the_link() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let _ip = handle
        .dial_under(key, Route::through(vec![]), None, &[], ip(), IfLinked::Ride)
        .expect("the call under 0xCC");
    let link = born(&mgmt_rx);
    let _text =
        handle.dial(key, Route::through(vec![]), None, &[], IfLinked::Ride).expect("the text call");
    assert!(mgmt_rx.try_recv().is_err(), "one link per pair of stations");
    assert_eq!(handle.link_count(), 1);
    assert!(matches!(link.inbox.attach.try_recv(), Ok(Served::Session(..))));
    assert!(port_rx.try_recv().is_err(), "the switch sends nothing for it");
}

#[test]
fn a_text_call_brings_its_paclen_to_a_link_it_makes_and_to_one_it_joins() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let _first = handle
        .dial(key, Route::through(vec![]), None, &[Setting::Paclen(bounded(64))], IfLinked::Ride)
        .unwrap();
    let link = born(&mgmt_rx);
    let Served::Session(_, paclen) = *link.served else { panic!("a link for the first call") };
    assert_eq!(paclen, NonZeroU16::new(64));

    let _second = handle
        .dial(key, Route::through(vec![]), None, &[Setting::Paclen(bounded(100))], IfLinked::Ride)
        .unwrap();
    let Ok(Served::Session(_, paclen)) = link.inbox.attach.try_recv() else {
        panic!("the second call is handed to the link");
    };
    assert_eq!(paclen, NonZeroU16::new(100));
}

#[test]
fn a_call_that_joins_a_link_rides_it_and_one_that_makes_a_link_does_not() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let text = handle.dial(key, Route::through(vec![]), None, &[], IfLinked::Ride).unwrap();
    let under_a_pid =
        handle.dial_under(key, Route::through(vec![]), None, &[], ip(), IfLinked::Ride).unwrap();
    assert_eq!((text.rides(), under_a_pid.rides()), (false, true));
}

#[test]
fn a_call_to_a_station_whose_call_is_ringing_is_refused() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    let _ringing = calls.try_take().expect("the call rings");
    let crossing = handle.dial(
        LinkKey::between(VHF, "N7LEM", "NJ7P-7"),
        Route::through(vec![]),
        None,
        &[],
        IfLinked::Ride,
    );
    assert_eq!(crossing.err(), Some(CallRefused::AlreadyLinked));
}

const IL2P: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
const FX25: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Fx25 };
const G3RUH: Mode = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Hdlc };
const DEFAULT: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };

fn heard_in(mode: Mode) -> Reception {
    Reception { mode: Some(mode), level: 0.5, noise_floor: 0.1, snr_db: 14.0, corrected: None }
}

#[test]
fn a_refusal_goes_back_in_the_mode_of_the_frame_it_answers() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let poll = urf_protocol::ax25::Poll::Poll;
    let call = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, poll).encode();
    handle.route_frame_at(VHF, &call, Some(heard_in(IL2P)), Instant::now());
    assert_eq!(port_rx.try_recv().unwrap().mode, Some(IL2P));
    handle.route_frame_at(VHF, &call, None, Instant::now());
    assert_eq!(port_rx.try_recv().unwrap().mode, Some(DEFAULT));
}

#[test]
fn a_repeated_frame_goes_on_in_the_mode_of_whoever_hears_it_next() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let modes = BTreeMap::from([
        (id("K1ABC"), port::Neighbor::sent_to_in(FX25)),
        (id("W1AW"), port::Neighbor::sent_to_in(G3RUH)),
    ]);
    handle.mac(VHF).unwrap().neighbors_are(modes);
    let repeated = |to: &str, via: &[&str]| {
        let via: Vec<_> = via.iter().map(|hop| id(hop)).collect();
        let frame = urf::ax25::codec::Frame::ui(
            id(to),
            id("N7LEM"),
            &via,
            urf_protocol::ax25::Pid::NoLayer3,
            b"x",
        );
        handle.route_frame_at(VHF, &frame.encode(), Some(heard_in(IL2P)), Instant::now());
        port_rx.try_recv().unwrap().mode
    };
    assert_eq!(repeated("W1AW", &["RELAY"]), Some(G3RUH));
    assert_eq!(repeated("W1AW", &["RELAY", "K1ABC"]), Some(FX25));
    assert_eq!(repeated("VK2DOT", &["RELAY"]), Some(DEFAULT));
}

#[test]
fn a_link_placed_takes_its_first_hops_mode_and_reckons_t1_from_its_rate() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let modes = BTreeMap::from([
        (id("K1ABC"), port::Neighbor::sent_to_in(G3RUH)),
        (id("W1AW"), port::Neighbor::sent_to_in(FX25)),
    ]);
    handle.mac(VHF).unwrap().neighbors_are(modes);
    let placed = |local: &str, via: Vec<station::Id>, given: Option<Mode>| {
        let _session = handle
            .dial(
                LinkKey::between(VHF, "W1AW", local),
                Route::through(via),
                given,
                &[],
                IfLinked::Ride,
            )
            .unwrap();
        let link_params = born(&mgmt_rx).link_params;
        (link_params.mode, link_params.baud_rate.get())
    };
    assert_eq!(placed("KZ2X-1", vec![id("K1ABC")], None), (Some(G3RUH), 9600));
    assert_eq!(placed("KZ2X-2", vec![], None), (Some(FX25), 1200));
    assert_eq!(placed("KZ2X-3", vec![], Some(G3RUH)), (Some(G3RUH), 9600));
}

#[test]
fn a_link_in_a_mode_of_its_own_asks_for_no_longer_an_i_field_than_that_framing_carries() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let n1 = |local: &str, via: &[&str], given: Mode| {
        let via = via.iter().map(|hop| id(hop)).collect();
        let key = LinkKey::between(VHF, "W1AW", local);
        let _session =
            handle.dial(key, Route::through(via), Some(given), &[], IfLinked::Ride).unwrap();
        born(&mgmt_rx).link_params.params.max_info_len().get()
    };
    let ieee802154 = Mode { modulation: Modulation::Oqpsk, framing: Framing::Ieee802154 };
    assert_eq!(n1("KZ2X-1", &[], ieee802154), 108);
    assert_eq!(n1("KZ2X-2", &["K1ABC"], ieee802154), 101);
    assert_eq!(n1("KZ2X-3", &["K1ABC", "RELAY"], ieee802154), 94);
    assert_eq!(n1("KZ2X-4", &["K1ABC"], IL2P), 256);
    assert_eq!(n1("KZ2X-5", &[], FX25), 256);
}

#[test]
fn a_link_in_fx25_keeps_its_ports_n1_and_has_the_paclen_one_block_carries_past_its_digipeaters() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let sizes = |local: &str, via: &[&str]| {
        let via = via.iter().map(|hop| id(hop)).collect();
        let key = LinkKey::between(VHF, "W1AW", local);
        let _session =
            handle.dial(key, Route::through(via), Some(FX25), &[], IfLinked::Ride).unwrap();
        let link_params = born(&mgmt_rx).link_params;
        (link_params.params.max_info_len().get(), link_params.paclen.ceiling().get())
    };
    assert_eq!(sizes("KZ2X-1", &[]), (256, 178));
    assert_eq!(sizes("KZ2X-2", &["K1ABC"]), (256, 171));
}

#[test]
fn a_link_on_a_dama_slave_port_waits_for_a_silent_master_as_long_as_the_port_says() {
    use protocol::ax25::state::{Dama, DamaSlave};
    let slave = DamaSlave { master_silence: Duration::from_secs(60) };
    let mut config = crate::config::PortConfig::for_tests("vhf");
    config.ax25.dama_slave = Some(slave);
    let (port_tx, _port_rx) = crossbeam_channel::unbounded();
    let mac = port::Mac::configured_as(&config, id("NJ7P"), ham("NJ7P"), BTreeMap::new(), port_tx)
        .unwrap();
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(mac))]));
    let (handle, mgmt_rx) = Handle::new(ports, id("NJ7P"));
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let _session = handle.dial(key, Route::through(vec![]), None, &[], IfLinked::Ride).unwrap();
    let link = born(&mgmt_rx);
    assert_eq!(link.link_params.context(&key).dama(), Dama::Slave(slave));
}

fn dama_slave_handle()
-> (Handle, crossbeam_channel::Receiver<Command>, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = port::Mac::station_for_tests("vhf", "NJ7P", port_tx).with_dama_slave();
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(mac))]));
    let (handle, mgmt_rx) = Handle::new(ports, id("NJ7P"));
    (handle, mgmt_rx, port_rx)
}

fn answers_a_masters_command_in_its_turn(command: Unnumbered, answer: Unnumbered) {
    let (handle, _mgmt_rx, port_rx) = dama_slave_handle();
    let poll = urf_protocol::ax25::Poll::Poll;
    let command = Frame::command_u(id("NJ7P"), id("N7LEM"), command, poll).as_dama_master();
    handle.route_frame(VHF, &command.encode());

    let reports = handle.mac(VHF).unwrap().dama_reports();
    let Ok(crate::dama::Report::Turn(turn)) = reports.try_recv() else {
        panic!("no turn");
    };
    let answers: Vec<Frame> =
        turn.answer.iter().map(|leaving| Frame::parse(leaving).unwrap()).collect();
    assert_eq!(answers, [Frame::response_u(id("N7LEM"), id("NJ7P"), answer, Final::Final)]);
    assert!(turn.data.is_empty() && reports.is_empty() && port_rx.is_empty());
}

#[test]
fn a_masters_disc_for_a_link_that_is_gone_is_answered_in_its_turn() {
    answers_a_masters_command_in_its_turn(Unnumbered::Disc, Unnumbered::Dm);
}

#[test]
fn a_masters_test_is_answered_in_its_turn() {
    answers_a_masters_command_in_its_turn(Unnumbered::Test, Unnumbered::Test);
}

#[test]
fn a_masters_call_that_nobody_serves_is_refused_in_its_turn() {
    answers_a_masters_command_in_its_turn(Unnumbered::Sabm, Unnumbered::Dm);
}

#[test]
fn a_masters_poll_for_a_link_that_is_gone_wakes_the_links_of_its_port() {
    use urf_protocol::ax25::{Poll, Seq, SupervisoryKind};
    let (handle, _mgmt_rx, _port_rx) = dama_slave_handle();
    let (entry, inbox) = LinkEntry::new();
    handle.insert_link(LinkKey::between(VHF, "W1AW", "NJ7P"), entry);
    let nr = Seq::zero(Modulus::Mod8);
    let poll = Frame::command_s(id("NJ7P"), id("N7LEM"), SupervisoryKind::Rr, nr, Poll::Poll);

    handle.route_frame(VHF, &poll.encode());
    assert_eq!(inbox.polled.try_iter().count(), 0);
    handle.route_frame(VHF, &poll.as_dama_master().encode());
    assert_eq!(inbox.polled.try_iter().count(), 1);
}

#[test]
fn a_masters_poll_heard_on_one_port_gives_no_turn_to_the_port_that_has_the_address_polled() {
    use urf_protocol::ax25::{Poll, Seq, SupervisoryKind};
    let (vhf_tx, vhf_rx) = crossbeam_channel::unbounded();
    let (uhf_tx, uhf_rx) = crossbeam_channel::unbounded();
    let vhf = port::Mac::station_for_tests("vhf", "NJ7P", vhf_tx).with_dama_slave();
    let uhf = port::Mac::station_for_tests("uhf", "KZ2X", uhf_tx).with_dama_slave();
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(vhf)), (UHF, Arc::new(uhf))]));
    let (handle, _mgmt_rx) = Handle::new(ports, id("NJ7P"));
    let (entry, inbox) = LinkEntry::new();
    handle.insert_link(LinkKey::between(UHF, "N7LEM", "KZ2X"), entry);
    let nr = Seq::zero(Modulus::Mod8);
    let rr = Frame::command_s(id("KZ2X"), id("N7LEM"), SupervisoryKind::Rr, nr, Poll::Poll);
    let poll = rr.as_dama_master().encode();
    let given = || (inbox.frames.try_iter().count(), inbox.polled.try_iter().count());

    handle.route_frame(VHF, &poll);
    assert_eq!(given(), (0, 0));
    assert!(vhf_rx.is_empty() && uhf_rx.is_empty());
    assert!([VHF, UHF].iter().all(|port| handle.mac(*port).unwrap().dama_reports().is_empty()));

    handle.route_frame(UHF, &poll);
    assert_eq!(given(), (1, 0));
}

#[test]
fn a_masters_call_that_rang_before_it_was_refused_is_answered_outside_its_turn() {
    let (handle, _mgmt_rx, port_rx) = dama_slave_handle();
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    let poll = urf_protocol::ax25::Poll::Poll;
    let sabm = Frame::command_u(id("NJ7P-7"), id("N7LEM"), Unnumbered::Sabm, poll);
    handle.route_frame(VHF, &sabm.as_dama_master().encode());
    let Some(crate::listener::Incoming::Held { held, .. }) = calls.try_take() else {
        panic!("the call rings");
    };

    drop(held);
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap(), dm_to_n7lem());
    assert!(handle.mac(VHF).unwrap().dama_reports().is_empty());
}

fn masters_call_accepted_after_it_rang(
    handle: &Handle,
    mgmt_rx: &crossbeam_channel::Receiver<Command>,
) -> (crate::link_thread::LinkThread, crate::session::Session) {
    let calls = listening_at(handle, "NJ7P");
    handle.route_frame(VHF, &masters_sabm());
    let session = answered(ringing(&calls));
    let now = Instant::now();
    let mut link = crate::link_thread::LinkThread::build(born(mgmt_rx), handle.clone(), now);
    run_until_idle(&mut link, now);
    (link, session)
}

fn masters_sabm() -> Bytes {
    let poll = urf_protocol::ax25::Poll::Poll;
    let sabm = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, poll);
    sabm.as_dama_master().encode()
}

fn turn_taken(
    reports: &crossbeam_channel::Receiver<crate::dama::Report>,
) -> (Vec<Frame>, Vec<Frame>) {
    let Ok(crate::dama::Report::Turn(turn)) = reports.try_recv() else {
        panic!("no turn");
    };
    let read = |frames: Vec<crate::port::Leaving>| {
        frames.iter().map(|leaving| Frame::parse(leaving).unwrap()).collect()
    };
    (read(turn.answer), read(turn.data))
}

#[test]
fn a_masters_call_that_rang_before_it_was_accepted_is_answered_first_when_the_master_calls_again() {
    let (handle, mgmt_rx, port_rx) = dama_slave_handle();
    let reports = handle.mac(VHF).unwrap().dama_reports();
    let (mut link, session) = masters_call_accepted_after_it_rang(&handle, &mgmt_rx);
    assert!(matches!(reports.try_recv(), Ok(crate::dama::Report::MasterSpeaks)));
    let text = urf_protocol::ax25::Pid::NoLayer3;
    session.send(text, Bytes::from_static(b"hello")).unwrap();
    run_until_idle(&mut link, Instant::now());
    assert!(reports.is_empty() && port_rx.is_empty(), "the UA waits for a poll");

    handle.route_frame(VHF, &masters_sabm());
    run_until_idle(&mut link, Instant::now());
    let zero = urf_protocol::ax25::Seq::zero(Modulus::Mod8);
    let no_poll = urf_protocol::ax25::Poll::NoPoll;
    let hello = Bytes::from_static(b"hello");
    let hello = Frame::command_i(id("N7LEM"), id("NJ7P"), zero, zero, no_poll, text, hello);
    assert_eq!(turn_taken(&reports), (vec![nj7p_to_n7lem(Unnumbered::Ua)], vec![hello]));
    assert!(reports.is_empty() && port_rx.is_empty());
}

#[test]
fn a_masters_call_that_rang_before_it_was_accepted_is_answered_when_another_link_is_polled() {
    let (handle, mgmt_rx, port_rx) = dama_slave_handle();
    let reports = handle.mac(VHF).unwrap().dama_reports();
    let (mut link, _session) = masters_call_accepted_after_it_rang(&handle, &mgmt_rx);
    assert!(matches!(reports.try_recv(), Ok(crate::dama::Report::MasterSpeaks)));
    assert!(reports.is_empty() && port_rx.is_empty(), "the UA waits for a poll");

    handle.polled(&LinkKey::between(VHF, "N7LEM", "NJ7P-7"));
    run_until_idle(&mut link, Instant::now());
    assert_eq!(turn_taken(&reports), (vec![nj7p_to_n7lem(Unnumbered::Ua)], vec![]));
    assert!(reports.is_empty() && port_rx.is_empty());
}

#[test]
fn an_accepted_call_whose_link_no_thread_can_run_is_answered_with_a_dm() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let mut session = answered(ringing(&calls));

    let no_thread = std::io::Error::from(std::io::ErrorKind::WouldBlock);
    born(&mgmt_rx).not_started(&no_thread, &handle);
    assert_eq!(sent_to_the_port(&port_rx), [nj7p_to_n7lem(Unnumbered::Dm)]);
    assert_eq!(session.read_now(), Some(session::Received::Closed(session::Closed::NoRoom)));
    assert_eq!(handle.link_count(), 0);
}

#[test]
fn the_monitor_reads_a_links_frames_by_the_modulus_it_numbers_them_by_each_way() {
    use urf::monitor::wire::Frame as Seen;
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key: LinkKey = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));
    handle.numbered(&key, Modulus::Mod128);
    let mut watching = handle.monitor().subscribe(crate::monitor::Filter::every_frame());
    let three = urf_protocol::ax25::Seq::new(3, Modulus::Mod128).unwrap();
    let ready = |to: &str, from: &str| {
        let rr = urf_protocol::ax25::SupervisoryKind::Rr;
        Frame::response_s(id(to), id(from), rr, three, Final::NotFinal)
    };
    let mut seen = || {
        let Some(Told::Item(crate::monitor::Event::Frame(passed))) = watching.try_recv() else {
            panic!("no frame was seen");
        };
        let Seen::Ax25(seen) = passed.observed.frame else { panic!("not AX.25") };
        let ControlField::S { nr, .. } = seen.frame.control else { panic!("not supervisory") };
        (nr.value(), seen.modulus_known)
    };
    handle.route_frame(VHF, &ready("NJ7P", "N7LEM").encode());
    assert_eq!(seen(), (3, true));
    let (mac, queued) = handle.leaving(VHF, &ready("N7LEM", "NJ7P"), None, None).unwrap();
    handle.numbered(&key, Modulus::Mod8);
    handle.transmitted((VHF, mac), &queued);
    assert_eq!(seen(), (3, true));
    handle.transmitted((VHF, mac), &port::Leaving { modulus: None, ..queued });
    assert_eq!(seen(), (0, false));
}

#[test]
fn no_frame_is_sent_or_delivered_or_seen_until_the_ports_are_started_and_none_is_kept() {
    let (port_tx, port_rx) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::station_for_tests("vhf", "NJ7P", port_tx));
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::clone(&mac))]));
    let (handle, mgmt_rx) = Handle::waiting(ports, id("NJ7P"));
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    let mut watching = handle.monitor().subscribe(crate::monitor::Filter::every_frame());
    let poll = urf_protocol::ax25::Poll::Poll;
    let sabm = Frame::command_u(id("NJ7P-7"), id("N7LEM"), Unnumbered::Sabm, poll).encode();
    let to_n7lem = Frame::command_u(id("N7LEM"), id("NJ7P"), Unnumbered::Sabm, poll);

    assert!(!handle.ports_started());
    handle.route_frame(VHF, &sabm);
    handle.transmit_on_port(VHF, &to_n7lem, None);
    assert!(calls.try_take().is_none(), "the call is not delivered");
    assert!(port_rx.try_recv().is_err(), "nothing is sent");
    assert!(watching.try_recv().is_none(), "nothing is seen");
    assert!(mac.observed(Instant::now()).is_empty(), "nobody is heard");

    assert_eq!(handle.start_ports(), Step::Taken);
    assert!(handle.ports_started());
    assert!(calls.try_take().is_none(), "the frame heard before is not kept");
    assert!(port_rx.try_recv().is_err(), "nor is the one sent before");
    handle.route_frame(VHF, &sabm);
    let ringing = calls.try_take();
    assert!(ringing.is_some(), "a call heard now is delivered");
    handle.transmit_on_port(VHF, &to_n7lem, None);
    assert_eq!(port_rx.try_recv().expect("sent now").frame, to_n7lem.encode());
    assert_eq!(handle.start_ports(), Step::TakenBefore);
    assert!(mgmt_rx.try_recv().is_err(), "no link is built for a call nobody has answered");
}

#[test]
fn a_link_to_a_neighbor_is_placed_along_the_path_configured_to_it() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let via = urf::ax25::wire::Path::new(vec![id("K1ABC"), id("K2ABC")]).unwrap();
    let through =
        port::Neighbor { via, mode: None, max_calls: None, options: NeighborOptions::default() };
    handle.mac(VHF).unwrap().neighbors_are(BTreeMap::from([(id("W1AW"), through)]));
    let path = |remote: &str| {
        let local = handle.identity_on(VHF).unwrap();
        let _session =
            handle.place_trying(id(remote), local, None, |end| Served::Session(end, None)).unwrap();
        let born = born(&mgmt_rx);
        let Origin { route, opened: Opened::Outbound } = &born.origin else {
            panic!("not placed by us")
        };
        route.ahead()
    };
    assert_eq!(path("W1AW"), [id("K1ABC"), id("K2ABC")]);
    assert_eq!(path("N7LEM"), []);
}

#[test]
fn the_same_two_stations_on_two_ports_have_a_link_on_each() {
    let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf", "uhf"]);
    let on = |port| LinkKey::between(port, "N7LEM", "NJ7P");
    let (_listener, calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("NJ7P")),
        crate::listener::Ports::Every,
    );
    let _dialed = handle
        .dial(on(VHF), Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("the call goes out");
    let dialed = born(&mgmt_rx);
    assert_eq!(dialed.key, on(VHF));

    let poll = urf_protocol::ax25::Poll::Poll;
    let sabm = Frame::command_u(id("NJ7P"), id("N7LEM"), Unnumbered::Sabm, poll).encode();
    handle.route_frame(UHF, &sabm);
    let _answered = calls.accept_held();
    let heard = born(&mgmt_rx);
    assert_eq!(heard.key, on(UHF));
    assert!(dialed.inbox.frames.try_recv().is_err(), "nothing heard on uhf is for the link on vhf");

    handle.route_frame(VHF, &sabm);
    assert!(dialed.inbox.frames.try_recv().is_ok());
    assert_eq!(call_of(*heard.served), sabm);
    assert_eq!(heard.inbox.frames.try_iter().count(), 0, "only the call that made it");
    let _again = handle
        .dial(on(UHF), Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("handed to the link on uhf");
    assert!(matches!(heard.inbox.attach.try_recv(), Ok(Served::Session(..))));
    assert!(dialed.inbox.attach.try_recv().is_err());
}

#[test]
fn the_answer_to_a_call_from_another_ports_address_reaches_the_link_on_the_port_called_on() {
    let port = |name, call| {
        let (tx, _rx) = crossbeam_channel::unbounded();
        Arc::new(port::Mac::station_for_tests(name, call, tx))
    };
    let ports = BTreeMap::from([(VHF, port("vhf", "NJ7P-1")), (UHF, port("uhf", "NJ7P"))]);
    let (handle, mgmt_rx) = Handle::new(Arc::new(ports), id("NJ7P"));
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let _session = handle
        .dial(key, Route::through(vec![]), None, &[], IfLinked::Ride)
        .expect("the call goes out");
    let dialed = born(&mgmt_rx);
    let ua = Frame::response_u(
        id("NJ7P"),
        id("N7LEM"),
        Unnumbered::Ua,
        urf_protocol::ax25::Final::Final,
    );
    handle.route_frame(VHF, &ua.encode());
    assert_eq!(dialed.inbox.frames.try_iter().count(), 1);
}

fn ip() -> urf::ax25::wire::ClientPid {
    urf::ax25::wire::ClientPid::try_from(0xCC).unwrap()
}

#[test]
fn a_call_under_a_listed_pid_joins_the_link_to_a_station() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let _text =
        handle.dial(key, Route::through(vec![]), None, &[], IfLinked::Ride).expect("the text call");
    let link = born(&mgmt_rx);
    let _ip = handle
        .dial_under(key, Route::through(vec![]), None, &[], ip(), IfLinked::Ride)
        .expect("the call under 0xCC");
    assert!(mgmt_rx.try_recv().is_err(), "one link per pair of stations");
    assert_eq!(handle.link_count(), 1);
    assert!(
        matches!(link.inbox.attach.try_recv(), Ok(Served::Circuit(pid, _, None)) if pid == ip())
    );
    assert!(port_rx.try_recv().is_err(), "nothing is sent for a call that joins a link");
}

#[test]
fn a_call_under_a_listed_pid_makes_a_link_where_there_is_none() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "W1AW", "NJ7P");
    let _ip = handle
        .dial_under(key, Route::through(vec![]), None, &[], ip(), IfLinked::Ride)
        .expect("the call under 0xCC");
    let link = born(&mgmt_rx);
    assert!(matches!(*link.served, Served::Circuit(pid, _, None) if pid == ip()));
    assert!(matches!(link.origin, Origin { opened: Opened::Outbound, .. }));
    assert_eq!(handle.link_count(), 1);
}

#[test]
fn a_call_under_a_listed_pid_to_a_station_whose_call_is_ringing_is_already_linked() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    let _ringing = calls.try_take().expect("the call rings");
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P-7");
    let crossing = handle.dial_under(key, Route::through(vec![]), None, &[], ip(), IfLinked::Ride);
    assert_eq!(crossing.err(), Some(CallRefused::AlreadyLinked));
}

fn peers_of(handle: &Handle, at: &str, peers: &[&str]) -> crate::listener::Arrivals {
    let takes = crate::listener::Takes::Only(crate::listener::Listing {
        octets: [0xCC].into(),
        peers: peers.iter().map(|peer| id(peer)).collect(),
    });
    let address = crate::listener::Address::Station(id(at));
    let every = crate::listener::Ports::Every;
    handle.listeners().open_taking(crate::listener::Kind::Ax25, address, every, takes).1
}

fn sabm_to(to: &str, from: &str) -> Bytes {
    Frame::command_u(id(to), id(from), Unnumbered::Sabm, urf_protocol::ax25::Poll::Poll).encode()
}

fn link_option(option: ax25::wire::Workaround) -> NeighborOptions {
    NeighborOptions { link: BTreeSet::from([option]), ..NeighborOptions::default() }
}

fn least_receive_limit_of_link(mgmt_rx: &crossbeam_channel::Receiver<Command>) -> u16 {
    born(mgmt_rx).link_params.least_receive_limit
}

#[test]
fn a_link_to_a_neighbor_with_long_info_fields_takes_260_octets_whichever_end_places_it() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (rose, _rose) = crossbeam_channel::bounded(1);
    let handle = handle.with_taps(Taps([(Owner::Rose, rose.into())].into()));
    let neighbors = [Via { id: id("KZ2X"), port: VHF }, Via { id: id("VK2DOT"), port: VHF }];
    handle.neighbors_are(Owner::Rose, BTreeSet::from(neighbors));
    let options = link_option(ax25::wire::Workaround::LongInfoFields);
    let long = crate::port::Neighbor {
        via: ax25::wire::Path::DIRECT,
        mode: None,
        max_calls: None,
        options,
    };
    handle.mac(VHF).unwrap().neighbors_are(BTreeMap::from([(id("KZ2X"), long)]));

    handle.route_frame(VHF, &sabm_to("NJ7P", "KZ2X"));
    assert_eq!(least_receive_limit_of_link(&mgmt_rx), 260);
    let _placed = handle
        .dial(
            LinkKey::between(VHF, "KZ2X", "NJ7P-3"),
            Route::through(vec![]),
            None,
            &[],
            IfLinked::Ride,
        )
        .unwrap();
    assert_eq!(least_receive_limit_of_link(&mgmt_rx), 260);
    handle.route_frame(VHF, &sabm_to("NJ7P", "VK2DOT"));
    assert_eq!(least_receive_limit_of_link(&mgmt_rx), 256);
    let _placed = handle
        .dial(
            LinkKey::between(VHF, "VK2DOT", "NJ7P-3"),
            Route::through(vec![]),
            None,
            &[],
            IfLinked::Ride,
        )
        .unwrap();
    assert_eq!(least_receive_limit_of_link(&mgmt_rx), 256);
}

fn segments_unnegotiated_on_link(mgmt_rx: &crossbeam_channel::Receiver<Command>) -> bool {
    born(mgmt_rx).link_params.segment_unnegotiated
}

#[test]
fn a_link_to_a_neighbor_with_segment_unnegotiated_says_so_whichever_end_places_it() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (rose, _rose) = crossbeam_channel::bounded(1);
    let handle = handle.with_taps(Taps([(Owner::Rose, rose.into())].into()));
    let neighbors = [Via { id: id("KZ2X"), port: VHF }, Via { id: id("VK2DOT"), port: VHF }];
    handle.neighbors_are(Owner::Rose, BTreeSet::from(neighbors));
    let options = link_option(ax25::wire::Workaround::SegmentUnnegotiated);
    let segmenting = crate::port::Neighbor {
        via: ax25::wire::Path::DIRECT,
        mode: None,
        max_calls: None,
        options,
    };
    handle.mac(VHF).unwrap().neighbors_are(BTreeMap::from([(id("KZ2X"), segmenting)]));

    handle.route_frame(VHF, &sabm_to("NJ7P", "KZ2X"));
    assert!(segments_unnegotiated_on_link(&mgmt_rx));
    let _placed = handle
        .dial(
            LinkKey::between(VHF, "KZ2X", "NJ7P-3"),
            Route::through(vec![]),
            None,
            &[],
            IfLinked::Ride,
        )
        .unwrap();
    assert!(segments_unnegotiated_on_link(&mgmt_rx));
    handle.route_frame(VHF, &sabm_to("NJ7P", "VK2DOT"));
    assert!(!segments_unnegotiated_on_link(&mgmt_rx));
}

fn admitted_as(mgmt_rx: &crossbeam_channel::Receiver<Command>) -> Admitted {
    match mgmt_rx.try_recv().expect("a link is built") {
        Command::NewLink(Born {
            origin: Origin { opened: Opened::Inbound(admitted), .. }, ..
        }) => admitted,
        other => panic!("expected an inbound NewLink, got {other:?}"),
    }
}

#[test]
fn a_peers_sabm_is_answered_and_rings_nobody() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let ip = peers_of(&handle, "KZ2X-7", &["N7LEM-1"]);
    let text = handle
        .listeners()
        .open(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(id("KZ2X-7")),
            crate::listener::Ports::Every,
        )
        .1;
    handle.route_frame(VHF, &sabm_to("KZ2X-7", "N7LEM-1"));
    assert_eq!(admitted_as(&mgmt_rx), Admitted::Peer);
    assert!(ip.try_take().is_none());
    assert!(text.try_take().is_none());
}

#[test]
fn a_sabm_from_no_peer_rings_the_text_endpoint_as_before() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let _ip = peers_of(&handle, "KZ2X-7", &["N7LEM-1"]);
    let text = handle
        .listeners()
        .open(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(id("KZ2X-7")),
            crate::listener::Ports::Every,
        )
        .1;
    handle.route_frame(VHF, &sabm_to("KZ2X-7", "W1AW-5"));
    assert!(matches!(text.try_take(), Some(crate::listener::Incoming::Held { .. })));
    assert!(mgmt_rx.try_recv().is_err());
}

#[test]
fn a_sabm_to_an_address_only_pid_endpoints_hold_is_ignored() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let _ip = peers_of(&handle, "QST", &["N7LEM-1"]);
    handle.route_frame(VHF, &sabm_to("QST", "W1AW-5"));
    assert!(mgmt_rx.try_recv().is_err());
    assert!(port_rx.try_recv().is_err(), "no UA and no DM");
}

#[test]
fn a_peers_sabm_to_an_address_only_pid_endpoints_hold_is_answered() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let _ip = peers_of(&handle, "KZ2X-9", &["N7LEM-1"]);
    handle.route_frame(VHF, &sabm_to("KZ2X-9", "N7LEM-1"));
    assert_eq!(admitted_as(&mgmt_rx), Admitted::Peer);
}

fn digipeater_listening(
    handle: &Handle,
    call: &str,
) -> (crate::listener::Id, crate::listener::Arrivals) {
    let name = crate::listener::Address::Digipeater(id(call));
    handle.listeners().open(crate::listener::Kind::Ax25, name, crate::listener::Ports::Every)
}

fn command_along(kind: Unnumbered, from: &str, to: &str, path: &[(&str, bool)]) -> Frame {
    let mut frame = Frame::command_u(id(to), id(from), kind, urf_protocol::ax25::Poll::Poll);
    frame.along(&marked(path));
    frame
}

const USER_TO_NJ7P: &[(&str, bool)] = &[("NJ7P", false), ("2080", false), ("175520", false)];

fn marked(path: &[(&str, bool)]) -> Vec<(station::Id, bool)> {
    path.iter().map(|&(call, repeated)| (id(call), repeated)).collect()
}

fn held_through(
    calls: &crate::listener::Arrivals,
) -> (LinkKey, Vec<station::Id>, crate::listener::Through, crate::served::Held<Setting>) {
    match calls.try_take() {
        Some(crate::listener::Incoming::Held {
            key, via, through: Some(through), held, ..
        }) => (key, via, through, held),
        _ => panic!("a call held through the digipeater"),
    }
}

#[test]
fn a_call_through_a_listening_digipeater_rings_it_with_the_path_on_either_side() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_listener, calls) = digipeater_listening(&handle, "NJ7P");
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", USER_TO_NJ7P);
    handle.route_frame(VHF, &sabm.encode());

    assert!(port_rx.try_recv().is_err(), "nothing repeated");
    let (key, via, through, held) = held_through(&calls);
    assert_eq!(key, LinkKey::between(VHF, "W1AW", "VE7APU"));
    assert_eq!(via, vec![]);
    let behind = test_ids(&["175520", "2080"]);
    assert_eq!(through, crate::listener::Through { digipeater: id("NJ7P"), behind });

    let _session = held.answer().try_recv().ok().flatten().expect("the call is answered");
    let born = born(&mgmt_rx);
    assert_eq!(born.key, LinkKey::between(VHF, "W1AW", "VE7APU"));
    let route = Route::along(test_ids(&["175520", "2080", "NJ7P"]), vec![]);
    assert_eq!(born.origin, Origin { route, opened: Opened::Access });
    assert_eq!(call_of(*born.served), sabm.encode());

    let disc = command_along(Unnumbered::Disc, "W1AW", "VE7APU", USER_TO_NJ7P);
    handle.route_frame(VHF, &disc.encode());
    assert_eq!(born.inbox.frames.try_recv().map(|frame| frame.encode()), Ok(disc.encode()));
    assert!(port_rx.try_recv().is_err(), "the circuit's frames are not repeated");
}

#[test]
fn a_digipeater_that_repeated_before_the_endpoints_address_goes_back_unmarked_after_it() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_listener, calls) = digipeater_listening(&handle, "NJ7P");
    let path = [("W1XX", true), ("NJ7P", false), ("2080", false)];
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", &path);
    handle.route_frame(VHF, &sabm.encode());

    let (_key, via, through, held) = held_through(&calls);
    assert_eq!(via, test_ids(&["W1XX"]));
    assert_eq!(through.behind, test_ids(&["2080"]));
    let _session = held.answer().try_recv().ok().flatten().expect("the call is answered");
    let route = Route::along(test_ids(&["2080", "NJ7P"]), test_ids(&["W1XX"]));
    assert_eq!(born(&mgmt_rx).origin, Origin { route, opened: Opened::Access });
}

const THROUGH_RELAY_TO_NJ7P: &[(&str, bool)] =
    &[("W1XX", true), ("RELAY", false), ("NJ7P", false), ("2080", false)];

#[test]
fn a_call_through_our_own_hops_before_a_digipeater_endpoint_goes_back_with_them_marked() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let (_listener, calls) = digipeater_listening(&handle, "NJ7P");
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", THROUGH_RELAY_TO_NJ7P);
    handle.route_frame(VHF, &sabm.encode());

    let (_key, via, through, held) = held_through(&calls);
    assert_eq!(via, test_ids(&["W1XX"]));
    assert_eq!(through.behind, test_ids(&["2080"]));
    let _session = held.answer().try_recv().ok().flatten().expect("the call is answered");
    let born = born(&mgmt_rx);
    let route = Route::along(test_ids(&["2080", "NJ7P", "RELAY"]), test_ids(&["W1XX"]));
    assert_eq!(born.origin, Origin { route, opened: Opened::Access });
    let marked = [("W1XX", true), ("RELAY", true), ("NJ7P", false), ("2080", false)];
    let marked = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", &marked);
    assert_eq!(call_of(*born.served), marked.encode());

    let disc = command_along(Unnumbered::Disc, "W1AW", "VE7APU", THROUGH_RELAY_TO_NJ7P);
    handle.route_frame(VHF, &disc.encode());
    assert_eq!(born.inbox.frames.try_recv().map(|frame| frame.encode()), Ok(disc.encode()));
    assert!(port_rx.try_recv().is_err(), "the circuit's frames are not repeated");
}

#[tokio::test]
async fn a_caller_through_our_own_hops_before_a_digipeater_endpoint_may_abandon_its_call() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let (_listener, calls) = digipeater_listening(&handle, "NJ7P");
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", THROUGH_RELAY_TO_NJ7P);
    handle.route_frame(VHF, &sabm.encode());
    let (_key, _via, _through, mut held) = held_through(&calls);

    let disc = command_along(Unnumbered::Disc, "W1AW", "VE7APU", THROUGH_RELAY_TO_NJ7P);
    handle.route_frame(VHF, &disc.encode());
    let abandoned = tokio::time::timeout(Duration::from_secs(5), held.abandoned()).await;
    assert_eq!(abandoned, Ok(crate::session::Closed::Normal));
    let mut dm = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Dm, Final::Final);
    dm.along(&marked(&[("2080", true), ("NJ7P", true), ("RELAY", true), ("W1XX", false)]));
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap(), dm);
    assert!(port_rx.try_recv().is_err(), "and nothing else");
}

#[test]
fn a_refused_call_through_a_digipeater_is_answered_dm_by_the_marked_path() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_listener, calls) = digipeater_listening(&handle, "NJ7P");
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", USER_TO_NJ7P);
    handle.route_frame(VHF, &sabm.encode());
    let (_key, _via, _through, held) = held_through(&calls);

    drop(held);
    let mut dm = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Dm, Final::Final);
    dm.along(&marked(&[("175520", true), ("2080", true), ("NJ7P", true)]));
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap(), dm);
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn a_listening_digipeater_comes_before_the_rose_switchs_own_user_access() {
    let (handle, mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    let (listener, calls) = digipeater_listening(&handle, "NJ7P");
    let sabm = user_sabm(&["NJ7P", "3020", "617385"]);
    handle.route_frame(VHF, &sabm.encode());

    let (key, _via, through, held) = held_through(&calls);
    assert_eq!((key, through.behind), (USER_KEY(), test_ids(&["617385", "3020"])));
    assert!(users_rx.try_recv().is_err(), "nothing for ROSE");
    assert!(mgmt_rx.try_recv().is_err(), "no link before the call is answered");
    assert!(port_rx.try_recv().is_err(), "nothing sent");

    drop(held);
    handle.listeners().remove(listener);
    handle.route_frame(VHF, &sabm.encode());
    assert_eq!(born(&mgmt_rx).key, USER_KEY());
    assert!(
        users_rx.try_recv().is_ok(),
        "the user's link goes to ROSE once the endpoint is closed"
    );
}

#[test]
fn a_digipeater_bound_and_not_listened_on_leaves_the_user_to_the_rose_switch() {
    let (handle, mgmt_rx, _port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    let name = crate::listener::Address::Digipeater(id("NJ7P"));
    let every = crate::listener::Ports::Every;
    handle.listeners().bind(crate::listener::Kind::Ax25, name, every, crate::listener::Takes::Rest);
    handle.route_frame(VHF, &user_sabm(&["NJ7P", "3020", "617385"]).encode());

    assert_eq!(born(&mgmt_rx).key, USER_KEY());
    assert!(users_rx.try_recv().is_ok(), "the user's link goes to ROSE");
}

#[test]
fn a_listening_digipeater_takes_calls_through_a_digipeat_address_and_leaves_ui_frames_repeated() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
    let (listener, calls) = digipeater_listening(&handle, "RELAY");
    let sabm = command_along(Unnumbered::Sabm, "W1AW", "VE7APU", &[("RELAY", false)]);
    handle.route_frame(VHF, &sabm.encode());
    assert!(port_rx.try_recv().is_err(), "the call is not repeated");
    let (key, _via, through, held) = held_through(&calls);
    assert_eq!((key.local, through.digipeater), (id("VE7APU"), id("RELAY")));

    let ui = Frame::ui(
        id("VE7APU"),
        id("W1AW"),
        &[id("RELAY")],
        urf_protocol::ax25::Pid::NoLayer3,
        b"hi",
    );
    handle.route_frame(VHF, &ui.encode());
    let repeated = Frame::parse(&port_rx.try_recv().expect("the UI frame is repeated")).unwrap();
    assert_eq!(repeated.path().hops().collect::<Vec<_>>(), vec![(id("RELAY"), true)]);

    drop(held);
    handle.listeners().remove(listener);
    handle.route_frame(VHF, &sabm.encode());
    let repeated = Frame::parse(&port_rx.try_recv().expect("the call is repeated again")).unwrap();
    assert_eq!(repeated.path().hops().collect::<Vec<_>>(), vec![(id("RELAY"), true)]);
}

#[test]
fn a_call_placed_through_a_digipeater_goes_marked_and_its_answers_reach_its_link_unrepeated() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "VE7APU", "W2VY");
    let route = Route::along(test_ids(&["617385", "3020", "NJ7P"]), test_ids(&["K1ABC"]));

    let _session = handle.dial_along(key, route.clone(), None, &[]).expect("the call is placed");
    let born = born(&mgmt_rx);
    assert_eq!(
        (born.key, born.origin),
        (key, Origin { route: route.clone(), opened: Opened::Outbound })
    );
    assert_eq!(handle.dial_along(key, route, None, &[]).err(), Some(CallRefused::AlreadyLinked));

    let mut ua = Frame::response_u(id("W2VY"), id("VE7APU"), Unnumbered::Ua, Final::Final);
    ua.along(&marked(&[("K1ABC", true), ("NJ7P", false), ("3020", false), ("617385", false)]));
    handle.route_frame(VHF, &ua.encode());
    assert_eq!(born.inbox.frames.try_recv().map(|frame| frame.encode()), Ok(ua.encode()));
    assert!(port_rx.try_recv().is_err(), "nothing repeated");
}

#[test]
fn a_station_and_a_digipeater_at_one_address_each_ring_for_their_own_calls() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_station, station_calls) = handle.listeners().open(
        crate::listener::Kind::Ax25,
        crate::listener::Address::Station(id("KZ2X-7")),
        crate::listener::Ports::Every,
    );
    let (_digipeater, digipeater_calls) = digipeater_listening(&handle, "KZ2X-7");

    handle.route_frame(VHF, &command_along(Unnumbered::Sabm, "N7LEM", "KZ2X-7", &[]).encode());
    let Some(crate::listener::Incoming::Held { key, through: None, held: _ringing, .. }) =
        station_calls.try_take()
    else {
        panic!("the direct call rings the station");
    };
    assert_eq!(key, LinkKey::between(VHF, "N7LEM", "KZ2X-7"));

    handle.route_frame(
        VHF,
        &command_along(Unnumbered::Sabm, "N7LEM", "VE7APU", &[("KZ2X-7", false)]).encode(),
    );
    let (key, _via, _through, _held) = held_through(&digipeater_calls);
    assert_eq!(key, LinkKey::between(VHF, "N7LEM", "VE7APU"));
    assert!(station_calls.try_take().is_none(), "the station is rung once");
    assert!(port_rx.try_recv().is_err(), "nothing sent");
}

#[test]
fn an_address_held_only_as_a_digipeater_is_not_answered_at() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_digipeater, calls) = digipeater_listening(&handle, "KZ2X-7");

    handle.route_frame(VHF, &command_along(Unnumbered::Sabm, "N7LEM", "KZ2X-7", &[]).encode());
    assert!(port_rx.try_recv().is_err(), "the call is ignored, not refused");
    assert!(calls.try_take().is_none());
    assert!(mgmt_rx.try_recv().is_err());
    assert!(!handle.answers_to(VHF, id("KZ2X-7")));
}

#[tokio::test]
async fn a_caller_that_disconnects_while_held_through_a_digipeater_abandons_the_call() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let (_listener, calls) = digipeater_listening(&handle, "NJ7P");
    handle.route_frame(
        VHF,
        &command_along(Unnumbered::Sabm, "W1AW", "VE7APU", USER_TO_NJ7P).encode(),
    );
    let (_key, _via, _through, mut held) = held_through(&calls);

    handle.route_frame(
        VHF,
        &command_along(Unnumbered::Disc, "W1AW", "VE7APU", USER_TO_NJ7P).encode(),
    );
    let abandoned = tokio::time::timeout(Duration::from_secs(5), held.abandoned()).await;
    assert_eq!(abandoned, Ok(crate::session::Closed::Normal));
    let mut dm = Frame::response_u(id("W1AW"), id("VE7APU"), Unnumbered::Dm, Final::Final);
    dm.along(&marked(&[("175520", true), ("2080", true), ("NJ7P", true)]));
    assert_eq!(Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap(), dm);
    drop(held);
    assert!(port_rx.try_recv().is_err(), "the abandoned call is answered once");
}

fn placing_on(
    handle: &Handle,
    key: LinkKey,
    if_linked: IfLinked,
) -> Result<crate::session::Session, CallRefused> {
    let serve = |end| Served::Session(end, None);
    handle.place_on(key, Route::through(vec![]), None, |params| params, serve, if_linked)
}

#[test]
fn placing_a_link_that_is_there_rides_it_or_is_refused_for_the_reason_given() {
    let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "VE7APU", "W2VY");
    let (entry, inbox) = LinkEntry::new();
    handle.insert_link(key, entry);

    for why in [CallRefused::AlreadyLinked, CallRefused::NotLive] {
        assert_eq!(placing_on(&handle, key, IfLinked::Refuse(why)).err(), Some(why));
        assert!(inbox.attach.try_recv().is_err(), "nothing rides the link");
    }
    assert!(placing_on(&handle, key, IfLinked::Ride).is_ok());
    assert!(matches!(inbox.attach.try_recv(), Ok(Served::Session(..))));
}

#[test]
fn a_call_that_may_not_join_a_link_is_placed_where_there_is_none() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let key = LinkKey::between(VHF, "VE7APU", "W2VY");
    let alone = IfLinked::Refuse(CallRefused::NotLive);
    let _first =
        handle.dial(key, Route::through(vec![]), None, &[], alone).expect("a link for the call");
    let link = born(&mgmt_rx);
    assert_eq!(link.key, key);
    let text = handle.dial(key, Route::through(vec![]), None, &[], alone);
    let under_a_pid = handle.dial_under(key, Route::through(vec![]), None, &[], ip(), alone);
    let refused = Some(CallRefused::NotLive);
    assert_eq!([text.err(), under_a_pid.err()], [refused, refused]);
}

const PEER: &str = "W2VY-1";

fn beside_a_node(
    taps: Taps,
    node: crate::identity::Identity,
    uhf: &str,
) -> (
    Handle,
    crossbeam_channel::Receiver<Command>,
    BTreeMap<port::Num, crossbeam_channel::Receiver<crate::port::Leaving>>,
) {
    let (handle, mgmt_rx, sent) = test_handle(&["vhf", "uhf"]);
    let handle = handle.with_taps(taps);
    let port = |call| crate::identity::PortIdentity { address: Some(id(call)), digipeat: vec![] };
    let identity = crate::identity::Identity {
        ports: BTreeMap::from([(VHF, port("KZ2X-1")), (UHF, port(uhf))]),
        ..node
    };
    for port in [VHF, UHF] {
        handle.answer_on(port, identity.answers_on(port));
    }
    (handle, mgmt_rx, sent)
}

fn beside_a_rose_node(
    uhf: &str,
) -> (
    Handle,
    crossbeam_channel::Receiver<Command>,
    BTreeMap<port::Num, crossbeam_channel::Receiver<crate::port::Leaving>>,
) {
    let (rose, _) = crossbeam_channel::bounded(1);
    let node = crate::identity::RoseNode {
        ax25: id("KZ2X-9"),
        address: rose_address("3100123456"),
        coverage: vec![],
        far_ends: urf::rose::wire::FarEnds::new(),
    };
    let node =
        crate::identity::Identity { rose: Some(node), ..crate::identity::Identity::default() };
    let (handle, mgmt_rx, sent) =
        beside_a_node(Taps([(Owner::Rose, rose.into())].into()), node, uhf);
    handle.neighbors_are(Owner::Rose, [VHF, UHF].map(|port| Via { id: id(PEER), port }).into());
    (handle, mgmt_rx, sent)
}

fn beside_a_netrom_node() -> (
    Handle,
    crossbeam_channel::Receiver<Command>,
    BTreeMap<port::Num, crossbeam_channel::Receiver<crate::port::Leaving>>,
) {
    let (netrom, _) = crossbeam_channel::bounded(1);
    let node = crate::identity::NetromNode {
        id: id("KZ2X-5"),
        alias: urf::netrom::Alias::BLANK,
        addresses: BTreeSet::new(),
    };
    let node =
        crate::identity::Identity { netrom: Some(node), ..crate::identity::Identity::default() };
    let (handle, mgmt_rx, sent) =
        beside_a_node(Taps([(Owner::Netrom, netrom.into())].into()), node, "KZ2X-2");
    handle.neighbors_are(Owner::Netrom, [VHF, UHF].map(|port| Via { id: id(PEER), port }).into());
    (handle, mgmt_rx, sent)
}

fn listening_at(handle: &Handle, address: &str) -> crate::listener::Arrivals {
    let address = crate::listener::Address::Station(id(address));
    let every = crate::listener::Ports::Every;
    handle.listeners().open(crate::listener::Kind::Ax25, address, every).1
}

#[test]
fn a_netrom_neighbors_sabm_to_the_netrom_node_is_answered_on_every_port_and_rings_nobody() {
    let (handle, mgmt_rx, sent) = beside_a_netrom_node();
    let calls = listening_at(&handle, "KZ2X-5");
    let managed = handle.clone();
    let management = std::thread::spawn(move || run_management(&mgmt_rx, managed));
    for port in [VHF, UHF] {
        handle.route_frame(port, &sabm_to("KZ2X-5", PEER));
        let answer = sent[&port].recv_timeout(Duration::from_secs(5)).expect("an answer");
        assert_eq!(
            Frame::parse(&answer).unwrap(),
            Frame::response_u(id(PEER), id("KZ2X-5"), Unnumbered::Ua, Final::Final)
        );
    }
    assert!(calls.try_take().is_none());
    handle.shutdown();
    drop(handle);
    management.join().expect("management exits cleanly");
}

#[test]
fn a_sabm_to_the_netrom_node_from_no_neighbor_is_refused_where_nobody_listens() {
    let (handle, mgmt_rx, sent) = beside_a_netrom_node();
    handle.route_frame(VHF, &sabm_to("KZ2X-5", "W1AW"));
    assert_eq!(
        Frame::parse(&sent[&VHF].try_recv().expect("a DM")).unwrap(),
        Frame::response_u(id("W1AW"), id("KZ2X-5"), Unnumbered::Dm, Final::Final)
    );
    assert!(mgmt_rx.try_recv().is_err());
    assert_eq!(handle.link_count(), 0);
}

#[test]
fn a_netrom_neighbors_sabm_to_the_ports_own_address_rings_the_endpoint_listening_there() {
    let (handle, mgmt_rx, sent) = beside_a_netrom_node();
    let calls = listening_at(&handle, "KZ2X-1");
    handle.route_frame(VHF, &sabm_to("KZ2X-1", PEER));
    assert!(sent[&VHF].try_recv().is_err(), "nothing is sent before the endpoint answers");
    let _session = calls.accept_held();
    let born = born(&mgmt_rx);
    assert_eq!(born.key, LinkKey::between(VHF, PEER, "KZ2X-1"));
    assert_eq!(
        born.origin,
        Origin { route: Route::through(vec![]), opened: Opened::Inbound(Admitted::TextService) }
    );
}

#[test]
fn a_rose_neighbors_sabm_to_the_rose_node_is_answered_on_every_port_and_rings_nobody() {
    let (handle, mgmt_rx, sent) = beside_a_rose_node("KZ2X-2");
    let calls = listening_at(&handle, "KZ2X-9");
    let managed = handle.clone();
    let management = std::thread::spawn(move || run_management(&mgmt_rx, managed));
    for port in [VHF, UHF] {
        handle.route_frame(port, &sabm_to("KZ2X-9", PEER));
        let answer = sent[&port].recv_timeout(Duration::from_secs(5)).expect("an answer");
        assert_eq!(
            Frame::parse(&answer).unwrap(),
            Frame::response_u(id(PEER), id("KZ2X-9"), Unnumbered::Ua, Final::Final)
        );
    }
    assert!(calls.try_take().is_none());
    handle.shutdown();
    drop(handle);
    management.join().expect("management exits cleanly");
}

#[test]
fn a_sabm_to_the_rose_node_from_no_neighbor_is_refused_where_nobody_listens() {
    let (handle, mgmt_rx, sent) = beside_a_rose_node("KZ2X-2");
    handle.route_frame(VHF, &sabm_to("KZ2X-9", "W1AW"));
    assert_eq!(
        Frame::parse(&sent[&VHF].try_recv().expect("a DM")).unwrap(),
        Frame::response_u(id("W1AW"), id("KZ2X-9"), Unnumbered::Dm, Final::Final)
    );
    assert!(mgmt_rx.try_recv().is_err());
    assert_eq!(handle.link_count(), 0);
}

#[test]
fn a_sabm_to_the_rose_node_from_no_neighbor_rings_an_endpoint_listening_there() {
    let (handle, mgmt_rx, sent) = beside_a_rose_node("KZ2X-2");
    let calls = listening_at(&handle, "KZ2X-9");
    handle.route_frame(VHF, &sabm_to("KZ2X-9", "W1AW"));
    assert!(sent[&VHF].try_recv().is_err(), "nothing is sent before the endpoint answers");
    let _session = calls.accept_held();
    let born = born(&mgmt_rx);
    assert_eq!(born.key, LinkKey::between(VHF, "W1AW", "KZ2X-9"));
    assert_eq!(
        born.origin,
        Origin { route: Route::through(vec![]), opened: Opened::Inbound(Admitted::TextService) }
    );
}

fn ui_through_the_rose_node() -> Bytes {
    let ui = Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3);
    Frame::command_u(id("VK3XX"), id("N7LEM"), ui, urf_protocol::ax25::Poll::NoPoll)
        .with_digipeaters(&[id("KZ2X-9")])
        .encode()
}

#[test]
fn a_frame_through_the_rose_node_is_repeated_only_by_the_port_whose_own_address_it_is() {
    let (handle, _mgmt_rx, sent) = beside_a_rose_node("KZ2X-2");
    handle.route_frame(VHF, &ui_through_the_rose_node());
    assert!(sent[&VHF].try_recv().is_err());
    assert!(sent[&UHF].try_recv().is_err());

    let (handle, _mgmt_rx, sent) = beside_a_rose_node("KZ2X-9");
    handle.route_frame(VHF, &ui_through_the_rose_node());
    assert!(sent[&VHF].try_recv().is_err());
    assert!(sent[&UHF].try_recv().is_err());

    handle.route_frame(UHF, &ui_through_the_rose_node());
    assert!(sent[&VHF].try_recv().is_err());
    let repeated = Frame::parse(&sent[&UHF].try_recv().expect("repeated on uhf")).unwrap();
    assert!(repeated.path_complete());
}

#[test]
fn a_user_calls_a_rose_address_through_the_rose_nodes_own_address() {
    let (handle, mgmt_rx, sent) = beside_a_rose_node("KZ2X-2");
    let (handle, users) = taking_users(handle);
    handle.route_frame(VHF, &user_sabm(&["KZ2X-9", "3020", "617385"]).encode());
    assert!(sent[&VHF].try_recv().is_err());
    let route = Route::along(test_ids(&["617385", "3020", "KZ2X-9"]), vec![]);
    assert_eq!(born(&mgmt_rx).origin, Origin { route, opened: Opened::Access });
    let user = users.try_recv().expect("the user's link goes to ROSE");
    assert_eq!(user.access.address(rose_address("3100123456")), rose_address("3020617385"));
}

#[test]
fn a_frame_of_our_own_from_the_rose_node_heard_back_is_no_station_heard() {
    let (handle, _mgmt_rx, _sent) = beside_a_rose_node("KZ2X-2");
    handle.route_frame(VHF, &sabm_to("W1AW", "KZ2X-9"));
    let heard = handle.mac(VHF).unwrap().observed(Instant::now());
    assert_eq!(heard.keys().copied().collect::<Vec<_>>(), []);
}

#[test]
fn a_switch_that_takes_no_more_links_refuses_a_call_with_dm_and_places_none() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.take_no_more_links();
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    assert_eq!(Frame::parse(&port_rx.try_recv().unwrap()).unwrap(), dm_to_n7lem());
    assert!(calls.try_take().is_none());
    let placed = handle.dial(
        LinkKey::between(VHF, "W1AW", "NJ7P-7"),
        Route::through(vec![]),
        None,
        &[],
        IfLinked::Ride,
    );
    assert_eq!(placed.err(), Some(CallRefused::Stopping));
    assert_eq!(handle.link_count(), 0);
    assert!(mgmt_rx.try_recv().is_err(), "no link is asked for");
}

#[test]
fn a_call_that_rings_when_the_switch_takes_no_more_links_is_abandoned_and_refused_with_dm() {
    let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening(&handle, crate::listener::Kind::Ax25, crate::listener::Ports::Every);
    handle.route_frame(VHF, &from_n7lem(Unnumbered::Sabm));
    let Some(crate::listener::Incoming::Held { mut held, .. }) = calls.try_take() else {
        panic!("the call rings");
    };
    handle.take_no_more_links();
    let abandoned = futures_util::FutureExt::now_or_never(held.abandoned());
    assert_eq!(abandoned, Some(session::Closed::DaemonShutdown));
    assert!(port_rx.try_recv().is_err());
    drop(held);
    assert_eq!(Frame::parse(&port_rx.try_recv().unwrap()).unwrap(), dm_to_n7lem());
}

#[test]
fn the_links_are_told_to_quiesce_and_the_last_to_go_is_reported() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
    let keys = [LinkKey::between(VHF, "N7LEM", "NJ7P"), LinkKey::between(VHF, "W1AW", "NJ7P")];
    let inboxes = keys.map(|key| {
        let (entry, inbox) = LinkEntry::new();
        handle.insert_link(key, entry);
        inbox
    });
    handle.take_no_more_links();
    let down = handle.quiesce_links();
    let told = inboxes.map(|inbox| inbox.control.try_recv());
    assert_eq!(told, [Ok(Control::Quiesce), Ok(Control::Quiesce)]);
    drop(handle.registered(keys[0]));
    assert_eq!(down.try_recv(), Err(crossbeam_channel::TryRecvError::Empty));
    assert_eq!(handle.links_up(), 1);
    drop(handle.registered(keys[1]));
    assert_eq!(down.try_recv(), Ok(()));
    assert_eq!(handle.links_up(), 0);
    assert_eq!(handle.quiesce_links().try_recv(), Ok(()), "with no link there is none to wait for");
}

fn ringing(calls: &crate::listener::Arrivals) -> crate::served::Held<Setting> {
    match calls.try_take() {
        Some(crate::listener::Incoming::Held { held, .. }) => held,
        _ => panic!("the call rings"),
    }
}

fn answered(held: crate::served::Held<Setting>) -> crate::session::Session {
    held.answer().try_recv().ok().flatten().expect("the call is answered")
}

fn call_of(served: Served) -> Bytes {
    let Served::Called(_, call, _) = served else {
        panic!("a link for the call");
    };
    call.encode()
}

fn by_the_router(end: crate::session::Attachment) -> Served {
    Served::Layer3(Owner::Netrom, end)
}

fn placed_by_the_router(
    handle: &Handle,
    remote: &str,
) -> Result<crate::session::Session, CallRefused> {
    let local = handle.identity(id("NJ7P"), VHF).unwrap();
    handle.place_trying(id(remote), local, None, by_the_router)
}

fn n7lem_to_nj7p(kind: Unnumbered) -> Bytes {
    Frame::command_u(id("NJ7P"), id("N7LEM"), kind, urf_protocol::ax25::Poll::Poll).encode()
}

fn nj7p_to_n7lem(kind: Unnumbered) -> Frame {
    Frame::response_u(id("N7LEM"), id("NJ7P"), kind, Final::Final)
}

#[test]
fn a_call_that_rang_when_the_router_asked_for_a_link_to_its_caller_comes_up_when_accepted() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let held = ringing(&calls);
    let placed = placed_by_the_router(&handle, "N7LEM");
    let mut session = answered(held);

    let now = Instant::now();
    let mut link = crate::link_thread::LinkThread::build(born(&mgmt_rx), handle.clone(), now);
    while let Some(woke) = link.poll() {
        assert!(link.step(woke, now));
    }
    let up = session::Effective {
        modulus: Modulus::Mod8,
        window: 4,
        n1: 256,
        paclen: 256,
        compression: false,
        largest_packet: 256,
        segments: false,
    };
    let connected = session::Received::Connected(session::Established::Ax25(up));
    assert_eq!(session.try_recv(), Some(connected));
    let ua = Frame::parse(&port_rx.try_recv().expect("a UA")).unwrap();
    assert_eq!(ua, nj7p_to_n7lem(Unnumbered::Ua));
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert_eq!(placed.err(), Some(CallRefused::AlreadyLinked));
    assert!(mgmt_rx.try_recv().is_err(), "one link");
}

#[test]
fn a_call_that_rang_when_the_router_asked_for_a_link_to_its_caller_is_refused_before_any_link() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let held = ringing(&calls);
    let placed = placed_by_the_router(&handle, "N7LEM");
    assert_eq!(placed.err(), Some(CallRefused::AlreadyLinked));
    assert!(mgmt_rx.try_recv().is_err(), "no link while the call rings");

    drop(held);
    let dm = Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap();
    assert_eq!(dm, nj7p_to_n7lem(Unnumbered::Dm));
    assert!(port_rx.try_recv().is_err(), "and nothing else");

    let _placed = placed_by_the_router(&handle, "N7LEM").expect("a link once the call is over");
    let route = Route::through(vec![]);
    assert_eq!(born(&mgmt_rx).origin, Origin { route, opened: Opened::Outbound });
}

#[test]
fn a_link_for_a_rose_user_whose_call_is_ringing_is_already_linked() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let _ringing = ringing(&calls);
    let placed = handle.place_for_user(VHF, id("N7LEM"), id("NJ7P"), Route::through(vec![]));
    assert_eq!(placed.err(), Some(CallRefused::AlreadyLinked));
    assert!(mgmt_rx.try_recv().is_err(), "no link");
}

#[test]
fn a_call_ringing_after_its_digipeater_endpoint_closed_is_not_also_given_to_rose() {
    let (handle, mgmt_rx, port_rx, users_rx) = rose_switch(crate::config::Digipeat::On);
    let (listener, calls) = digipeater_listening(&handle, "NJ7P");
    let sabm = user_sabm(&["NJ7P", "3020", "617385"]);
    handle.route_frame(VHF, &sabm.encode());
    let _ringing = ringing(&calls);
    handle.listeners().remove(listener);

    handle.route_frame(VHF, &sabm.encode());
    assert!(users_rx.try_recv().is_err(), "nothing for ROSE");
    assert!(mgmt_rx.try_recv().is_err(), "no link");
    assert!(port_rx.try_recv().is_err(), "nothing sent");
}

#[test]
fn a_call_on_a_link_whose_xid_was_answered_rings_once_and_goes_to_that_link_when_accepted() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Xid));
    let negotiated = born(&mgmt_rx);
    assert!(calls.try_take().is_none(), "an XID is no call");

    let sabm = n7lem_to_nj7p(Unnumbered::Sabm);
    handle.route_frame(VHF, &sabm);
    let held = ringing(&calls);
    handle.route_frame(VHF, &sabm);
    assert!(calls.try_take().is_none(), "the call rings once");
    let placed = placed_by_the_router(&handle, "N7LEM");
    assert_eq!(placed.err(), Some(CallRefused::AlreadyLinked));

    let _session = answered(held);
    let Ok(Served::Called(_, called, _)) = negotiated.inbox.attach.try_recv() else {
        panic!("the link is given the call");
    };
    assert_eq!(called.encode(), sabm);
    assert!(negotiated.inbox.attach.try_recv().is_err(), "and nothing else");
    assert!(mgmt_rx.try_recv().is_err(), "one link");
    assert!(port_rx.try_recv().is_err(), "the link answers, not the switch");
}

#[test]
fn a_call_refused_on_a_link_whose_xid_was_answered_gets_dm_and_the_link_is_told() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Xid));
    let negotiated = born(&mgmt_rx);
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));

    drop(ringing(&calls));
    let dm = Frame::parse(&port_rx.try_recv().expect("a DM")).unwrap();
    assert_eq!(dm, nj7p_to_n7lem(Unnumbered::Dm));
    assert!(port_rx.try_recv().is_err(), "and nothing else");
    assert_eq!(negotiated.inbox.control.try_recv(), Ok(Control::Disconnect));
}

#[test]
fn a_call_abandoned_on_a_link_whose_xid_was_answered_may_be_made_again() {
    let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Xid));
    let negotiated = born(&mgmt_rx);
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let mut held = ringing(&calls);

    let disc = n7lem_to_nj7p(Unnumbered::Disc);
    handle.route_frame(VHF, &disc);
    let abandoned = futures_util::FutureExt::now_or_never(held.abandoned());
    assert_eq!(abandoned, Some(session::Closed::Normal));
    let heard: Vec<Bytes> = negotiated.inbox.frames.try_iter().map(|f| f.encode()).collect();
    assert_eq!(heard, [n7lem_to_nj7p(Unnumbered::Xid), disc]);
    drop(held);
    assert!(port_rx.try_recv().is_err(), "the link answers the DISC, not the switch");

    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let _again = ringing(&calls);
}

#[test]
fn a_call_whose_link_ends_while_it_rings_is_given_a_new_link_when_accepted() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Xid));
    let negotiated = born(&mgmt_rx);
    let sabm = n7lem_to_nj7p(Unnumbered::Sabm);
    handle.route_frame(VHF, &sabm);
    let held = ringing(&calls);
    drop(negotiated);
    assert!(matches!(mgmt_rx.try_recv(), Ok(Command::LinkDown { key: gone }) if gone == key));
    assert_eq!(handle.link_count(), 0);

    let _session = answered(held);
    let called = born(&mgmt_rx);
    assert_eq!(called.key, key);
    assert_eq!(call_of(*called.served), sabm);
    assert!(called.inbox.frames.try_recv().is_err(), "and nothing else");
}

const TO_NJ7P_AND_THROUGH_IT: [(&str, &[(&str, bool)]); 2] =
    [("NJ7P", &[]), ("VE7APU", USER_TO_NJ7P)];

fn listening_for(handle: &Handle, path: &[(&str, bool)]) -> crate::listener::Arrivals {
    match path {
        [] => listening_at(handle, "NJ7P"),
        _ => digipeater_listening(handle, "NJ7P").1,
    }
}

fn held_from_w1aw(
    handle: &Handle,
    calls: &crate::listener::Arrivals,
    to: &str,
    path: &[(&str, bool)],
) -> crate::served::Held<Setting> {
    handle.route_frame(VHF, &command_along(Unnumbered::Sabm, "W1AW", to, path).encode());
    ringing(calls)
}

fn answer_to_w1aw(kind: Unnumbered, from: &str, path: &[(&str, bool)]) -> Frame {
    let back: Vec<_> = path.iter().rev().map(|&(call, _)| (id(call), true)).collect();
    let mut frame = Frame::response_u(id("W1AW"), id(from), kind, Final::Final);
    frame.along(&back);
    frame
}

fn sent_to_the_port(port_rx: &crossbeam_channel::Receiver<crate::port::Leaving>) -> Vec<Frame> {
    port_rx.try_iter().map(|frame| Frame::parse(&frame).unwrap()).collect()
}

fn run_until_idle(link: &mut crate::link_thread::LinkThread, now: Instant) {
    while let Some(woke) = link.poll() {
        assert!(link.step(woke, now));
    }
}

fn polled_rr(to: &str, path: &[(&str, bool)]) -> Bytes {
    let zero = urf_protocol::seq::Seq::zero(Modulus::Mod8);
    let (rr, poll) = (urf_protocol::ax25::SupervisoryKind::Rr, urf_protocol::ax25::Poll::Poll);
    let mut frame = Frame::command_s(id(to), id("W1AW"), rr, zero, poll);
    frame.along(&marked(path));
    frame.encode()
}

fn i_frame(to: &str, path: &[(&str, bool)], poll: urf_protocol::ax25::Poll) -> Bytes {
    let zero = urf_protocol::seq::Seq::zero(Modulus::Mod8);
    let text = urf_protocol::ax25::Pid::NoLayer3;
    let info = Bytes::from_static(b"hello");
    let mut frame = Frame::command_i(id(to), id("W1AW"), zero, zero, poll, text, info);
    frame.along(&marked(path));
    frame.encode()
}

#[test]
fn a_callers_rr_i_frames_and_sabm_draw_nothing_while_its_call_is_held_and_it_can_be_accepted() {
    for (to, path) in TO_NJ7P_AND_THROUGH_IT {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let calls = listening_for(&handle, path);
        let held = held_from_w1aw(&handle, &calls, to, path);
        for frame in [
            polled_rr(to, path),
            i_frame(to, path, urf_protocol::ax25::Poll::Poll),
            i_frame(to, path, urf_protocol::ax25::Poll::NoPoll),
            command_along(Unnumbered::Sabm, "W1AW", to, path).encode(),
        ] {
            handle.route_frame(VHF, &frame);
            assert_eq!(sent_to_the_port(&port_rx), [], "to {to}: {frame:02x?}");
        }
        assert!(mgmt_rx.try_recv().is_err(), "no link before the call is accepted");

        let _session = answered(held);
        assert_eq!(born(&mgmt_rx).key, LinkKey::between(VHF, "W1AW", to));
        assert_eq!(sent_to_the_port(&port_rx), []);
    }
}

#[test]
fn a_callers_polled_ui_frame_draws_no_answer_while_its_call_is_held_and_it_can_be_accepted() {
    let repeated: &[(&str, bool)] = &[("NJ7P", true), ("2080", false), ("175520", false)];
    let ui = |to, path| {
        let kind = Unnumbered::Ui(urf_protocol::ax25::Pid::NoLayer3);
        command_along(kind, "W1AW", to, path).with_info(Bytes::from_static(b"beacon"))
    };
    for ((to, path), sent) in
        TO_NJ7P_AND_THROUGH_IT.into_iter().zip([vec![], vec![ui("VE7APU", repeated)]])
    {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let calls = listening_for(&handle, path);
        let held = held_from_w1aw(&handle, &calls, to, path);
        handle.route_frame(VHF, &ui(to, path).encode());
        assert_eq!(sent_to_the_port(&port_rx), sent, "to {to}");

        let _session = answered(held);
        assert_eq!(born(&mgmt_rx).key, LinkKey::between(VHF, "W1AW", to));
    }
}

#[test]
fn a_callers_test_command_while_its_call_is_held_is_answered_and_the_call_can_be_accepted() {
    for (to, path) in TO_NJ7P_AND_THROUGH_IT {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let calls = listening_for(&handle, path);
        let held = held_from_w1aw(&handle, &calls, to, path);
        let test = command_along(Unnumbered::Test, "W1AW", to, path)
            .with_info(Bytes::from_static(b"loop"));
        handle.route_frame(VHF, &test.encode());
        let answer =
            answer_to_w1aw(Unnumbered::Test, to, path).with_info(Bytes::from_static(b"loop"));
        assert_eq!(sent_to_the_port(&port_rx), [answer], "to {to}");

        let _session = answered(held);
        assert_eq!(born(&mgmt_rx).key, LinkKey::between(VHF, "W1AW", to));
    }
}

#[test]
fn a_callers_xid_while_its_call_is_held_is_answered_by_the_link_the_call_gets_when_accepted() {
    for (to, path) in TO_NJ7P_AND_THROUGH_IT {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let calls = listening_for(&handle, path);
        let held = held_from_w1aw(&handle, &calls, to, path);
        handle.route_frame(VHF, &command_along(Unnumbered::Xid, "W1AW", to, path).encode());

        let now = Instant::now();
        let mut link = crate::link_thread::LinkThread::build(born(&mgmt_rx), handle.clone(), now);
        run_until_idle(&mut link, now);
        let sent = sent_to_the_port(&port_rx);
        let [xid] = &sent[..] else { panic!("to {to}: one answer, not {sent:?}") };
        let answer = answer_to_w1aw(Unnumbered::Xid, to, path).with_info(xid.info().clone());
        assert_eq!(xid, &answer);

        let _session = answered(held);
        run_until_idle(&mut link, now);
        assert_eq!(sent_to_the_port(&port_rx), [answer_to_w1aw(Unnumbered::Ua, to, path)]);
        assert!(mgmt_rx.try_recv().is_err(), "one link");
    }
}

#[test]
fn a_caller_that_abandons_a_call_after_an_xid_may_call_again_the_same_way() {
    for (to, path) in TO_NJ7P_AND_THROUGH_IT {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let calls = listening_for(&handle, path);
        let _first = held_from_w1aw(&handle, &calls, to, path);
        handle.route_frame(VHF, &command_along(Unnumbered::Xid, "W1AW", to, path).encode());
        let _negotiated = born(&mgmt_rx);
        handle.route_frame(VHF, &command_along(Unnumbered::Disc, "W1AW", to, path).encode());

        let _second = held_from_w1aw(&handle, &calls, to, path);
        assert_eq!(sent_to_the_port(&port_rx), [], "to {to}: the link answers, not the switch");
        assert!(mgmt_rx.try_recv().is_err(), "one link");
    }
}

#[test]
fn a_callers_rr_does_not_reach_the_link_that_answered_its_xid_while_its_call_is_held() {
    for (to, path) in TO_NJ7P_AND_THROUGH_IT {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let calls = listening_for(&handle, path);
        let _held = held_from_w1aw(&handle, &calls, to, path);
        let xid = command_along(Unnumbered::Xid, "W1AW", to, path).encode();
        handle.route_frame(VHF, &xid);
        let negotiated = born(&mgmt_rx);
        handle.route_frame(VHF, &polled_rr(to, path));
        let heard: Vec<Bytes> = negotiated.inbox.frames.try_iter().map(|f| f.encode()).collect();
        assert_eq!(heard, [xid], "to {to}");
        assert_eq!(sent_to_the_port(&port_rx), []);
    }
}

#[test]
fn a_call_answered_with_a_paclen_brings_it_to_the_link_made_for_the_call() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let options = Settings::new(vec![Setting::Paclen(bounded(64))]).unwrap();
    let accepted = futures_util::FutureExt::now_or_never(ringing(&calls).accept(options));
    let _session = accepted.expect("answered at once").expect("accepted");
    let Served::Called(_, _, settings) = *born(&mgmt_rx).served else {
        panic!("a link for the call");
    };
    assert_eq!(*settings, [Setting::Paclen(bounded(64))]);
}

#[test]
fn a_station_whose_link_management_could_not_be_asked_for_may_call_again() {
    let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
    let calls = listening_at(&handle, "NJ7P");
    drop(mgmt_rx);
    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let _ended = answered(ringing(&calls));
    assert_eq!(handle.link_count(), 0);
    assert_eq!(handle.quiesce_links().try_recv(), Ok(()), "there is no link to wait for");

    handle.route_frame(VHF, &n7lem_to_nj7p(Unnumbered::Sabm));
    let _again = ringing(&calls);
}

const COMMANDS_WAITING: usize = 5000;

fn switch_behind_by_many_commands() -> (Handle, crossbeam_channel::Receiver<Command>) {
    let (port_tx, _) = crossbeam_channel::unbounded();
    let mac = port::Mac::station_for_tests("vhf", "NJ7P", port_tx);
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(mac))]));
    let (handle, commands) = Handle::with_max_links(ports, 1);
    handle.start_ports();
    let modem = crate::config::ModemName::from("tnc");
    for _ in 0..COMMANDS_WAITING {
        handle.modem_reconnected(&modem, &[]);
    }
    (handle, commands)
}

#[test]
fn a_link_that_ends_while_many_commands_wait_is_joined_and_no_longer_named() {
    let (handle, commands) = switch_behind_by_many_commands();
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");
    let (link_tx, _link_rx) = crossbeam_channel::unbounded();
    handle.insert_link(key, LinkEntry::fed_by(link_tx));
    let registered = handle.registered(key);
    let (ending, ended) = crossbeam_channel::bounded::<()>(0);
    let link = std::thread::spawn(move || {
        drop(registered);
        drop(ending);
    });
    let vhf = port::name("vhf");
    let mut threads = LinkThreads(BTreeMap::from([(key, (vhf.clone(), link))]));
    assert_eq!(ended.recv(), Err(crossbeam_channel::RecvError));
    assert_eq!(handle.link_count(), 0);
    assert_eq!(threads.on(std::slice::from_ref(&vhf)), vec![key]);

    let management = Management::new(handle);
    for command in commands.try_iter() {
        assert!(management.manage(&mut threads, command));
    }

    assert_eq!(threads.on(&[vhf]), vec![]);
}

#[test]
fn a_call_placed_while_many_commands_wait_is_given_to_management() {
    let (handle, commands) = switch_behind_by_many_commands();
    let key = LinkKey::between(VHF, "N7LEM", "NJ7P");

    let _session =
        handle.dial(key, Route::through(vec![]), None, &[], IfLinked::Ride).expect("a link");

    assert_eq!(handle.link_count(), 1);
    let asked: Vec<LinkKey> = commands
        .try_iter()
        .filter_map(|command| match command {
            Command::NewLink(born) => Some(born.key),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [key]);
}

#[test]
fn a_clear_channel_is_told_to_netrom_and_rose_where_the_port_runs_them_and_not_to_flexnet() {
    let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf", "uhf"]);
    let owners = [Owner::Netrom, Owner::Rose, Owner::Flexnet];
    let heard = owners.map(|owner| (owner, crossbeam_channel::unbounded()));
    let taps = Taps(heard.iter().map(|(owner, (tap, _))| (*owner, tap.clone().into())).collect());
    let handle = handle.with_taps(taps);
    let node = id("NJ7P");
    handle.mac(VHF).unwrap().answer(port::Answers {
        address: Some(node),
        layer3: [(Owner::Netrom, node), (Owner::Rose, node), (Owner::Flexnet, node)].into(),
        flexnet: None,
        digipeat: vec![],
        hamaddr: None,
    });
    let told = || {
        heard.each_ref().map(|(_, (_, rx))| {
            let clear = |from_link| match from_link {
                FromLink::ChannelClear(port) => port,
                other => panic!("not a clear channel: {other:?}"),
            };
            rx.try_iter().map(clear).collect::<Vec<_>>()
        })
    };
    handle.channel_clear(VHF);
    assert_eq!(told(), [vec![VHF], vec![VHF], vec![]]);
    handle.channel_clear(UHF);
    assert_eq!(told(), [vec![UHF], vec![], vec![]]);
}
