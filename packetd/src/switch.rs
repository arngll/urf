//! Shared routing types for the frame switch.
//!
//! Every port thread and link thread holds a [`SwitchHandle`] clone.
//! The handle provides lock-free reads of the frozen port map and
//! read-heavy / write-rare access to the live link table.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use bytes::Bytes;
use crossbeam_channel::Sender;
use tracing::warn;

use protocol::station;

/// Key for AX.25 link state machines: (remote, local) station IDs.
pub(crate) type LinkKey = (station::Id, station::Id);

/// Per-link entry in the switch's routing table.
pub(crate) struct LinkEntry {
    /// Send frames to this link's thread.
    pub(crate) tx: Sender<protocol::ax25::Frame>,
    /// Which port this link lives on (for transmit routing).
    #[allow(dead_code)] // Read by upcoming session/bridge routing.
    pub(crate) port: String,
}

/// Parameters carried by [`SwitchCommand::NewLink`] for link thread construction.
pub(crate) struct LinkParams {
    pub(crate) params: protocol::ax25::state::NegotiatedParams,
    pub(crate) baud_rate: u32,
    pub(crate) kill_timeout: std::time::Duration,
    pub(crate) version_override: protocol::ax25::VersionOverride,
}

/// Commands for the switch management channel (rare operations).
pub(crate) enum SwitchCommand {
    /// A new link needs to be created.  The placeholder [`LinkEntry`]
    /// is already inserted -- management spawns the thread with
    /// the receiver end of the placeholder's channel.
    NewLink {
        key: LinkKey,
        port: String,
        frame_rx: crossbeam_channel::Receiver<protocol::ax25::Frame>,
        link_params: LinkParams,
    },
    /// A link has been torn down.
    LinkDown { key: LinkKey },
    /// Shut down the management loop.  The management thread drops its
    /// internal sender so the channel closes once all link threads exit.
    Shutdown,
}

/// Shared routing table for frame dispatch.
///
/// Held (via `Clone`) by every port thread and link thread.
/// The link table is read-heavy (every received frame) and
/// write-rare (only on connect/disconnect).
#[derive(Clone)]
pub(crate) struct SwitchHandle {
    links: Arc<RwLock<BTreeMap<LinkKey, LinkEntry>>>,
    /// Port transmit channels.  Frozen at startup -- no `RwLock` needed.
    ports: Arc<BTreeMap<String, Sender<Bytes>>>,
    mgmt: Sender<SwitchCommand>,
}

#[allow(dead_code)] // Methods used by tests and upcoming session/bridge tasks.
impl SwitchHandle {
    /// Create a new switch handle.
    pub(crate) fn new(
        ports: Arc<BTreeMap<String, Sender<Bytes>>>,
        mgmt: Sender<SwitchCommand>,
    ) -> Self {
        Self {
            links: Arc::new(RwLock::new(BTreeMap::new())),
            ports,
            mgmt,
        }
    }

    /// Look up a link's frame sender by key.
    ///
    /// Acquires a read lock, clones the sender, and releases the lock
    /// before returning -- callers never hold the lock while sending.
    pub(crate) fn lookup_link(&self, key: &LinkKey) -> Option<Sender<protocol::ax25::Frame>> {
        let table = self.links.read().expect("link table lock poisoned");
        table.get(key).map(|entry| entry.tx.clone())
    }

    /// Insert a link entry into the routing table.
    pub(crate) fn insert_link(&self, key: LinkKey, entry: LinkEntry) {
        let mut table = self.links.write().expect("link table lock poisoned");
        table.insert(key, entry);
    }

    /// Atomically look up or insert a link entry.
    ///
    /// If the key exists, returns the existing sender (cloned).
    /// If vacant, inserts the entry and returns `None`.
    /// Holds a single write lock across both operations — no TOCTOU.
    pub(crate) fn get_or_insert_link(
        &self,
        key: LinkKey,
        entry: LinkEntry,
    ) -> Option<Sender<protocol::ax25::Frame>> {
        let mut table = self.links.write().expect("link table lock poisoned");
        match table.entry(key) {
            std::collections::btree_map::Entry::Occupied(e) => Some(e.get().tx.clone()),
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(entry);
                None
            }
        }
    }

    /// Remove a link entry from the routing table.
    pub(crate) fn remove_link(&self, key: &LinkKey) {
        let mut table = self.links.write().expect("link table lock poisoned");
        table.remove(key);
    }

    /// Transmit raw bytes on a named port.
    ///
    /// Logs a warning if the port is unknown or its channel is full.
    pub(crate) fn transmit_on_port(&self, name: &str, bytes: Bytes) {
        match self.ports.get(name) {
            Some(tx) => {
                if let Err(e) = tx.try_send(bytes) {
                    warn!(port = name, "port transmit channel full: {e}");
                }
            }
            None => {
                warn!(port = name, "transmit on unknown port");
            }
        }
    }

    /// Returns `true` if the link table is empty.
    pub(crate) fn has_no_links(&self) -> bool {
        let table = self.links.read().expect("link table lock poisoned");
        table.is_empty()
    }

    /// Reference to the management channel sender.
    pub(crate) fn mgmt(&self) -> &Sender<SwitchCommand> {
        &self.mgmt
    }

    /// Decompose into components for the management thread.
    ///
    /// Returns `(MgmtHandle, Sender)`.  The `MgmtHandle` has the link
    /// table and port map but no management sender, so the management
    /// thread does not keep its own channel alive.  The sender is used
    /// to build `SwitchHandle`s for spawned link threads, then dropped
    /// when the loop exits.
    fn into_management(self) -> (MgmtHandle, Sender<SwitchCommand>) {
        let mgmt_handle = MgmtHandle {
            links: self.links,
            ports: self.ports,
        };
        (mgmt_handle, self.mgmt)
    }
}

/// Restricted handle used only by `run_management`.
///
/// Contains the link table and port map but not the management sender,
/// preventing a self-referential keepalive on the management channel.
struct MgmtHandle {
    links: Arc<RwLock<BTreeMap<LinkKey, LinkEntry>>>,
    ports: Arc<BTreeMap<String, Sender<Bytes>>>,
}

impl MgmtHandle {
    /// Remove a link entry from the routing table.
    fn remove_link(&self, key: &LinkKey) {
        let mut table = self.links.write().expect("link table lock poisoned");
        table.remove(key);
    }

    /// Build a full [`SwitchHandle`] for a link thread.
    fn link_handle(&self, mgmt: &Sender<SwitchCommand>) -> SwitchHandle {
        SwitchHandle {
            links: Arc::clone(&self.links),
            ports: Arc::clone(&self.ports),
            mgmt: mgmt.clone(),
        }
    }
}

/// Run the switch management loop.
///
/// Handles link lifecycle: spawning new link threads on `NewLink`,
/// cleaning up on `LinkDown`.  Runs until `Shutdown` is received or
/// all command senders are dropped.
///
/// On `Shutdown`, drops the internal sender so the channel closes once
/// all active link threads exit, then drains remaining `LinkDown`
/// messages before joining threads.
pub(crate) fn run_management(rx: crossbeam_channel::Receiver<SwitchCommand>, handle: SwitchHandle) {
    // Decompose: management holds MgmtHandle (no sender); link threads
    // get full SwitchHandles built from the sender.  After Shutdown the
    // sender is dropped so the channel closes once link threads exit.
    let (mgmt, tx) = handle.into_management();
    let mut mgmt_tx = Some(tx);
    let mut threads: BTreeMap<LinkKey, (String, std::thread::JoinHandle<()>)> = BTreeMap::new();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            SwitchCommand::NewLink {
                key,
                port,
                frame_rx,
                link_params,
            } => {
                // After Shutdown, reject late arrivals.
                let Some(ref tx) = mgmt_tx else {
                    tracing::warn!("NewLink after Shutdown -- ignoring");
                    mgmt.remove_link(&key);
                    continue;
                };
                let switch = mgmt.link_handle(tx);
                let port_name = port.clone();
                let thread_name = format!("link-{}-{}", key.0, key.1);
                match std::thread::Builder::new()
                    .name(thread_name)
                    .spawn(move || {
                        let mut lt = crate::link_thread::LinkThread::new(
                            key,
                            port,
                            frame_rx,
                            link_params,
                            switch,
                        );
                        lt.run();
                    }) {
                    Ok(jh) => {
                        tracing::info!(
                            port = %port_name, remote = %key.0, local = %key.1,
                            "link thread spawned"
                        );
                        threads.insert(key, (port_name, jh));
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "failed to spawn link thread");
                        mgmt.remove_link(&key);
                    }
                }
            }
            SwitchCommand::LinkDown { key } => {
                mgmt.remove_link(&key);
                if let Some((port_name, jh)) = threads.remove(&key) {
                    let _ = jh.join();
                    tracing::info!(
                        port = %port_name, remote = %key.0, local = %key.1,
                        "link thread joined"
                    );
                    crate::metrics::record_link_torn_down(&port_name);
                }
            }
            SwitchCommand::Shutdown => {
                tracing::info!("management shutdown requested");
                // Drop our sender so the channel closes once all link
                // threads finish and drop their senders.
                mgmt_tx = None;
            }
        }
    }

    // All senders dropped -- join remaining threads.
    for (key, (port_name, jh)) in threads {
        if let Err(e) = jh.join() {
            tracing::error!(
                port = %port_name, remote = %key.0, local = %key.1,
                "link thread panicked at shutdown: {e:?}"
            );
        } else {
            tracing::info!(
                port = %port_name, remote = %key.0, local = %key.1,
                "link thread joined (shutdown)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ax25::Frame;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    /// Helper: build a SwitchHandle with the given port names and a
    /// management channel, returning the handle plus the mgmt receiver.
    fn test_handle(
        port_names: &[&str],
    ) -> (
        SwitchHandle,
        crossbeam_channel::Receiver<SwitchCommand>,
        BTreeMap<String, crossbeam_channel::Receiver<Bytes>>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        let mut port_rxs = BTreeMap::new();
        for &name in port_names {
            let (tx, rx) = crossbeam_channel::unbounded();
            ports.insert(name.to_owned(), tx);
            port_rxs.insert(name.to_owned(), rx);
        }
        let handle = SwitchHandle::new(Arc::new(ports), mgmt_tx);
        (handle, mgmt_rx, port_rxs)
    }

    /// Parse a known AX.25 UI frame from raw bytes for routing tests.
    /// NJ7P <- N7LEM, UI command frame.
    fn dummy_frame() -> Frame {
        // Same raw bytes used in protocol crate classify tests.
        const RAW: [u8; 16] = [
            0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61,
            0x3E, 0xF0,
        ];
        Frame::parse(&RAW).unwrap()
    }

    #[test]
    fn switch_handle_starts_empty() {
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&[]);
        assert!(handle.has_no_links());
    }

    #[test]
    fn switch_handle_link_routing() {
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Unknown key returns None.
        assert!(handle.lookup_link(&key).is_none());

        // Insert a link entry.
        let (link_tx, link_rx) = crossbeam_channel::unbounded();
        handle.insert_link(
            key,
            LinkEntry {
                tx: link_tx,
                port: "vhf".to_owned(),
            },
        );

        // Lookup returns a cloned sender.
        let sender = handle.lookup_link(&key).expect("link should exist");

        // Send a frame through the cloned sender, verify arrival.
        let frame = dummy_frame();
        sender.send(frame).unwrap();
        let received = link_rx.recv().unwrap();
        assert_eq!(*received.dst_id(), test_id("NJ7P"));
        assert_eq!(*received.src_id(), test_id("N7LEM"));

        // Remove the link.
        handle.remove_link(&key);
        assert!(handle.lookup_link(&key).is_none());
        assert!(handle.has_no_links());
    }

    #[test]
    fn switch_handle_transmit_on_port() {
        let (handle, _mgmt_rx, port_rxs) = test_handle(&["vhf"]);
        let vhf_rx = &port_rxs["vhf"];

        // Transmit on a known port.
        handle.transmit_on_port("vhf", Bytes::from_static(b"test"));
        let received = vhf_rx.recv().unwrap();
        assert_eq!(&received[..], b"test");

        // Transmit on unknown port should not panic (just logs).
        handle.transmit_on_port("nonexistent", Bytes::from_static(b"gone"));
    }

    // -- management thread --

    fn test_link_params() -> LinkParams {
        use protocol::ax25::VersionOverride;
        use protocol::ax25::state::NegotiatedParams;
        use std::time::Duration;

        LinkParams {
            params: NegotiatedParams::from_config(
                4,
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
            ),
            baud_rate: 1200,
            kill_timeout: Duration::from_secs(600),
            version_override: VersionOverride::Auto,
        }
    }

    #[test]
    fn management_new_link_spawns_thread() {
        let (handle, mgmt_rx, port_rxs) = test_handle(&["vhf"]);
        let vhf_rx = &port_rxs["vhf"];

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Create a placeholder link entry (as dispatch_to_link does).
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        handle.insert_link(
            key,
            LinkEntry {
                tx: link_tx.clone(),
                port: "vhf".to_owned(),
            },
        );

        // Send a SABM into the link channel before the thread spawns.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        link_tx.send(sabm).unwrap();

        // Run management in a background thread.
        let mgmt_handle = handle.clone();
        let mgmt_thread = std::thread::spawn(move || {
            run_management(mgmt_rx, mgmt_handle);
        });

        // Send the NewLink command.
        handle
            .mgmt()
            .send(SwitchCommand::NewLink {
                key,
                port: "vhf".to_owned(),
                frame_rx: link_rx,
                link_params: test_link_params(),
            })
            .unwrap();

        // The spawned link thread should process the SABM and emit UA
        // on the port channel.
        let response_bytes = vhf_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("expected UA on port channel from spawned link thread");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: protocol::ax25::frame::UnnumberedKind::Ua,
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
        handle.mgmt().send(SwitchCommand::Shutdown).unwrap();
        drop(handle);
        drop(port_rxs);
        mgmt_thread
            .join()
            .expect("management thread should exit cleanly");
    }

    #[test]
    fn management_link_down_removes_entry() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

        // Grab the link table Arc for post-join verification, without
        // keeping a SwitchHandle (and its mgmt sender) alive.
        let links = Arc::clone(&handle.links);

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Pre-insert a link entry so there is something to remove.
        let (link_tx, _link_rx) = crossbeam_channel::unbounded();
        handle.insert_link(
            key,
            LinkEntry {
                tx: link_tx,
                port: "vhf".to_owned(),
            },
        );
        assert!(links.read().unwrap().contains_key(&key));

        // Run management in a background thread.
        let mgmt_handle = handle.clone();
        let mgmt_thread = std::thread::spawn(move || {
            run_management(mgmt_rx, mgmt_handle);
        });

        // Send LinkDown then Shutdown, drop all handles.
        handle.mgmt().send(SwitchCommand::LinkDown { key }).unwrap();
        handle.mgmt().send(SwitchCommand::Shutdown).unwrap();
        drop(handle);
        mgmt_thread
            .join()
            .expect("management thread should exit cleanly");

        // The link entry should have been removed by the management loop.
        let table = links.read().unwrap();
        assert!(
            !table.contains_key(&key),
            "link entry should be removed after LinkDown"
        );
        assert!(table.is_empty());
    }
}
