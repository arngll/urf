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
}
