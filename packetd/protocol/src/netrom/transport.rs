//! NET/ROM transport circuit state machine.
//!
//! Per-circuit state types with transition methods, analogous to
//! `ax25::state`.  Simpler than AX.25: fewer states, 8-bit sequence
//! numbers, no modulus negotiation.

use std::collections::VecDeque;

use bytes::Bytes;

use super::header::{Opcode, TransportHeader};
use crate::station;

// ---------------------------------------------------------------------------
// Circuit identity
// ---------------------------------------------------------------------------

/// A circuit endpoint identifier (index + ID pair).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CircuitId {
    pub(crate) index: u8,
    pub(crate) id: u8,
}

// ---------------------------------------------------------------------------
// Output actions
// ---------------------------------------------------------------------------

/// Actions emitted by transport circuit transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Send a NET/ROM transport frame.
    Send(TransportHeader, Bytes),
    /// Indication to the upper layer.
    Indication(Indication),
}

/// Events delivered to the application layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indication {
    /// Incoming connection request.
    ConnectRequest {
        remote: station::Id,
        window_size: u8,
    },
    /// Our connect request was accepted.
    ConnectConfirm { window_size: u8 },
    /// Connection was refused.
    ConnectRefused,
    /// Circuit disconnected.
    Disconnected,
    /// Received data.
    Data { data: Bytes },
}

// ---------------------------------------------------------------------------
// State types
// ---------------------------------------------------------------------------

/// No circuit exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idle;

/// Connect request sent, awaiting connect-ack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectPending {
    pub(crate) local: CircuitId,
    pub(crate) remote_id: station::Id,
    pub(crate) window_size: u8,
}

/// Active circuit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Active {
    pub(crate) local: CircuitId,
    pub(crate) remote: CircuitId,
    /// TX sequence number (next to send).
    pub(crate) tx_seq: u8,
    /// RX sequence number (next expected).
    pub(crate) rx_seq: u8,
    /// Negotiated window size.
    pub(crate) window_size: u8,
    /// Peer has choked us (stop sending).
    pub(crate) peer_choked: bool,
    /// Frames awaiting acknowledgment.
    pub(crate) pending: VecDeque<(u8, Bytes)>,
}

/// Disconnect request sent, awaiting disconnect-ack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisconnectPending {
    pub(crate) local: CircuitId,
    pub(crate) remote: CircuitId,
}

// ---------------------------------------------------------------------------
// Transitions
// ---------------------------------------------------------------------------

impl Idle {
    /// Initiate a connection.
    ///
    /// `user_call` is the originating user's callsign.
    /// `node_call` is the originating node's callsign.
    pub fn connect(
        self,
        local: CircuitId,
        remote_id: station::Id,
        window_size: u8,
        user_call: crate::netrom::header::NodeAddress,
        node_call: crate::netrom::header::NodeAddress,
    ) -> (ConnectPending, Vec<Output>) {
        let hdr = TransportHeader {
            circuit_index: local.index,
            circuit_id: local.id,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::ConnectRequest,
            more_follows: false,
            nak: false,
            choke: false,
        };
        // Info: window_size (1) + user callsign (7) + node callsign (7).
        let mut info = Vec::with_capacity(15);
        info.push(window_size);
        info.extend_from_slice(&user_call.encode());
        info.extend_from_slice(&node_call.encode());
        (
            ConnectPending {
                local,
                remote_id,
                window_size,
            },
            vec![Output::Send(hdr, Bytes::from(info))],
        )
    }
}

/// Result of receiving connect-ack: accepted or refused.
pub enum ConnectAckResult {
    /// Connection accepted.
    Accepted(Active, Vec<Output>),
    /// Connection refused — back to Idle.
    Refused(Idle, Vec<Output>),
}

impl ConnectPending {
    /// Connect-ack received.
    pub fn on_connect_ack(self, hdr: &TransportHeader) -> ConnectAckResult {
        if hdr.is_connection_refused() {
            return ConnectAckResult::Refused(
                Idle,
                vec![Output::Indication(Indication::ConnectRefused)],
            );
        }
        let remote = CircuitId {
            index: hdr.tx_seq,
            id: hdr.rx_seq,
        };
        ConnectAckResult::Accepted(
            Active {
                local: self.local,
                remote,
                tx_seq: 0,
                rx_seq: 0,
                window_size: self.window_size,
                peer_choked: false,
                pending: VecDeque::new(),
            },
            vec![Output::Indication(Indication::ConnectConfirm {
                window_size: self.window_size,
            })],
        )
    }
}

impl Active {
    /// Send data on the circuit.  Returns None if window full or choked.
    pub fn send_data(&mut self, data: Bytes) -> Option<Output> {
        if self.peer_choked {
            return None;
        }
        let outstanding = self.pending.len();
        if outstanding >= self.window_size as usize {
            return None;
        }
        let seq = self.tx_seq;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        self.pending.push_back((seq, data.clone()));
        let hdr = TransportHeader {
            circuit_index: self.remote.index,
            circuit_id: self.remote.id,
            tx_seq: seq,
            rx_seq: self.rx_seq,
            opcode: Opcode::Information,
            more_follows: false,
            nak: false,
            choke: false,
        };
        Some(Output::Send(hdr, data))
    }

    /// Received data from peer.
    pub fn on_information(&mut self, hdr: &TransportHeader, data: Bytes) -> Vec<Output> {
        let mut outputs = Vec::new();
        if hdr.tx_seq == self.rx_seq {
            self.rx_seq = self.rx_seq.wrapping_add(1);
            outputs.push(Output::Indication(Indication::Data { data }));
            // Send info-ack.
            let ack = TransportHeader {
                circuit_index: self.remote.index,
                circuit_id: self.remote.id,
                tx_seq: self.tx_seq,
                rx_seq: self.rx_seq,
                opcode: Opcode::InformationAck,
                more_follows: false,
                nak: false,
                choke: false,
            };
            outputs.push(Output::Send(ack, Bytes::new()));
        }
        // Process choke.
        self.peer_choked = hdr.choke;
        outputs
    }

    /// Info-ack received — acknowledge our sent frames.
    pub fn on_info_ack(&mut self, hdr: &TransportHeader) {
        self.peer_choked = hdr.choke;

        // Validate rx_seq is within the pending window before removing.
        // A stale or duplicate ack outside the window must be ignored
        // to avoid draining unrelated pending frames.
        let oldest = match self.pending.front() {
            Some((seq, _)) => *seq,
            None => return,
        };
        let distance = hdr.rx_seq.wrapping_sub(oldest);
        if distance > self.pending.len() as u8 {
            return;
        }

        // Remove acknowledged frames up to (not including) rx_seq.
        while let Some((seq, _)) = self.pending.front() {
            if *seq == hdr.rx_seq {
                break;
            }
            self.pending.pop_front();
        }
    }

    /// Request disconnect.
    pub fn disconnect(self) -> (DisconnectPending, Vec<Output>) {
        let hdr = TransportHeader {
            circuit_index: self.remote.index,
            circuit_id: self.remote.id,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::DisconnectRequest,
            more_follows: false,
            nak: false,
            choke: false,
        };
        (
            DisconnectPending {
                local: self.local,
                remote: self.remote,
            },
            vec![Output::Send(hdr, Bytes::new())],
        )
    }
}

impl DisconnectPending {
    /// Disconnect-ack received.
    pub fn on_disconnect_ack(self) -> (Idle, Vec<Output>) {
        (Idle, vec![Output::Indication(Indication::Disconnected)])
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn local_cid() -> CircuitId {
        CircuitId { index: 1, id: 42 }
    }

    fn remote_id() -> station::Id {
        station::Id::try_from("N7LEM").unwrap()
    }

    fn test_active() -> Active {
        Active {
            local: local_cid(),
            remote: CircuitId { index: 10, id: 20 },
            tx_seq: 0,
            rx_seq: 0,
            window_size: 4,
            peer_choked: false,
            pending: VecDeque::new(),
        }
    }

    fn test_ack(active: &Active, rx_seq: u8) -> TransportHeader {
        TransportHeader {
            circuit_index: active.local.index,
            circuit_id: active.local.id,
            tx_seq: 0,
            rx_seq,
            opcode: Opcode::InformationAck,
            more_follows: false,
            nak: false,
            choke: false,
        }
    }

    fn test_node_addrs() -> (
        crate::netrom::header::NodeAddress,
        crate::netrom::header::NodeAddress,
    ) {
        let user = crate::netrom::header::NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        let node = crate::netrom::header::NodeAddress {
            id: station::Id::try_from("NJ7P-2").unwrap(),
        };
        (user, node)
    }

    #[test]
    fn connect_lifecycle() {
        let (user, node) = test_node_addrs();
        let (pending, outputs) = Idle.connect(local_cid(), remote_id(), 4, user, node);
        assert_eq!(outputs.len(), 1);
        let Output::Send(ref hdr, _) = outputs[0] else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::ConnectRequest);

        let ack_hdr = TransportHeader {
            circuit_index: pending.local.index,
            circuit_id: pending.local.id,
            tx_seq: 10, // Remote circuit index.
            rx_seq: 20, // Remote circuit ID.
            opcode: Opcode::ConnectAck,
            more_follows: false,
            nak: false,
            choke: false,
        };
        let ConnectAckResult::Accepted(active, outputs) = pending.on_connect_ack(&ack_hdr) else {
            panic!("expected Accepted");
        };
        assert_eq!(active.remote, CircuitId { index: 10, id: 20 });
        assert!(
            outputs.contains(&Output::Indication(Indication::ConnectConfirm {
                window_size: 4,
            }))
        );

        let mut active = active;
        let out = active.send_data(Bytes::from_static(b"hello")).unwrap();
        let Output::Send(ref hdr, ref data) = out else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::Information);
        assert_eq!(hdr.tx_seq, 0);
        assert_eq!(&data[..], b"hello");

        let (pending, outputs) = active.disconnect();
        let Output::Send(ref hdr, _) = outputs[0] else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::DisconnectRequest);

        let (_, outputs) = pending.on_disconnect_ack();
        assert!(outputs.contains(&Output::Indication(Indication::Disconnected)));
    }

    #[test]
    fn receive_data_and_ack() {
        let mut active = test_active();

        let info_hdr = TransportHeader {
            circuit_index: active.local.index,
            circuit_id: active.local.id,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::Information,
            more_follows: false,
            nak: false,
            choke: false,
        };
        let outputs = active.on_information(&info_hdr, Bytes::from_static(b"world"));

        assert!(outputs.contains(&Output::Indication(Indication::Data {
            data: Bytes::from_static(b"world"),
        })));
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, Output::Send(h, _) if h.opcode == Opcode::InformationAck))
        );
        assert_eq!(active.rx_seq, 1);
    }

    #[test]
    fn window_full_blocks_send() {
        let mut active = Active {
            window_size: 2,
            ..test_active()
        };

        assert!(active.send_data(Bytes::from_static(b"a")).is_some());
        assert!(active.send_data(Bytes::from_static(b"b")).is_some());
        assert!(active.send_data(Bytes::from_static(b"c")).is_none());
    }

    #[test]
    fn choke_blocks_send() {
        let mut active = Active {
            peer_choked: true,
            ..test_active()
        };

        assert!(active.send_data(Bytes::from_static(b"blocked")).is_none());
    }

    // --- Connection refused ---

    #[test]
    fn connect_refused_via_choke() {
        let (user, node) = test_node_addrs();
        let (pending, _) = Idle.connect(local_cid(), remote_id(), 4, user, node);

        // choke=true in ConnectAck signals refusal.
        let refused_hdr = TransportHeader {
            circuit_index: pending.local.index,
            circuit_id: pending.local.id,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::ConnectAck,
            more_follows: false,
            nak: false,
            choke: true,
        };
        let result = pending.on_connect_ack(&refused_hdr);

        let ConnectAckResult::Refused(_, outputs) = result else {
            panic!("expected Refused");
        };
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], Output::Indication(Indication::ConnectRefused));
    }

    // --- Disconnect lifecycle ---

    #[test]
    fn disconnect_sends_disconnect_request_to_remote() {
        let active = Active {
            tx_seq: 5,
            rx_seq: 3,
            ..test_active()
        };
        let (dp, outputs) = active.disconnect();
        assert_eq!(dp.local, local_cid());
        assert_eq!(dp.remote, CircuitId { index: 10, id: 20 });
        assert_eq!(outputs.len(), 1);
        let Output::Send(ref hdr, ref data) = outputs[0] else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::DisconnectRequest);
        assert_eq!(hdr.circuit_index, 10);
        assert_eq!(hdr.circuit_id, 20);
        assert!(data.is_empty());
    }

    #[test]
    fn disconnect_ack_returns_idle_and_indication() {
        let dp = DisconnectPending {
            local: local_cid(),
            remote: CircuitId { index: 10, id: 20 },
        };
        let (idle, outputs) = dp.on_disconnect_ack();
        let _ = idle;
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0], Output::Indication(Indication::Disconnected));
    }

    // --- Stale ack guard ---

    #[test]
    fn info_ack_stale_ack_ignored() {
        // Pending: seq 5, 6, 7. rx_seq=3 is before oldest (5), so stale.
        let mut active = Active {
            tx_seq: 8,
            pending: VecDeque::from([
                (5, Bytes::from_static(b"a")),
                (6, Bytes::from_static(b"b")),
                (7, Bytes::from_static(b"c")),
            ]),
            ..test_active()
        };
        let ack = test_ack(&active, 3);
        active.on_info_ack(&ack);
        assert_eq!(active.pending.len(), 3);
    }

    #[test]
    fn info_ack_empty_pending_ignored() {
        let mut active = test_active();
        let ack = test_ack(&active, 5);
        active.on_info_ack(&ack);
        assert!(active.pending.is_empty());
    }

    #[test]
    fn info_ack_removes_acknowledged_frames() {
        // Pending: seq 0, 1, 2. Ack rx_seq=2 removes seq 0 and 1.
        let mut active = Active {
            tx_seq: 3,
            pending: VecDeque::from([
                (0, Bytes::from_static(b"a")),
                (1, Bytes::from_static(b"b")),
                (2, Bytes::from_static(b"c")),
            ]),
            ..test_active()
        };
        let ack = test_ack(&active, 2);
        active.on_info_ack(&ack);
        assert_eq!(active.pending.len(), 1);
        assert_eq!(active.pending[0].0, 2);
    }

    #[test]
    fn info_ack_acknowledges_all_pending() {
        // Pending: seq 0, 1. Ack rx_seq=2 removes both.
        let mut active = Active {
            tx_seq: 2,
            pending: VecDeque::from([(0, Bytes::from_static(b"a")), (1, Bytes::from_static(b"b"))]),
            ..test_active()
        };
        let ack = test_ack(&active, 2);
        active.on_info_ack(&ack);
        assert!(active.pending.is_empty());
    }

    // --- Choke handling ---

    #[test]
    fn info_ack_with_choke_sets_peer_choked() {
        let mut active = test_active();
        let ack = TransportHeader {
            choke: true,
            ..test_ack(&active, 0)
        };
        active.on_info_ack(&ack);
        assert!(active.peer_choked);
    }

    #[test]
    fn info_ack_without_choke_clears_peer_choked() {
        let mut active = Active {
            peer_choked: true,
            ..test_active()
        };
        let ack = test_ack(&active, 0);
        active.on_info_ack(&ack);
        assert!(!active.peer_choked);
    }

    #[test]
    fn on_information_choke_sets_peer_choked() {
        let mut active = test_active();
        let info_hdr = TransportHeader {
            circuit_index: active.local.index,
            circuit_id: active.local.id,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::Information,
            more_follows: false,
            nak: false,
            choke: true,
        };
        active.on_information(&info_hdr, Bytes::from_static(b"data"));
        assert!(active.peer_choked);
    }

    // --- Out-of-order data ---

    #[test]
    fn on_information_out_of_order_ignored() {
        let mut active = test_active();
        // tx_seq=5 but rx_seq=0 expected, so out of order.
        let info_hdr = TransportHeader {
            circuit_index: active.local.index,
            circuit_id: active.local.id,
            tx_seq: 5,
            rx_seq: 0,
            opcode: Opcode::Information,
            more_follows: false,
            nak: false,
            choke: false,
        };
        let outputs = active.on_information(&info_hdr, Bytes::from_static(b"ooo"));
        assert!(outputs.is_empty());
        assert_eq!(active.rx_seq, 0);
    }

    // --- Send data tracks tx_seq wrapping ---

    #[test]
    fn send_data_wraps_tx_seq() {
        let mut active = Active {
            tx_seq: 255,
            ..test_active()
        };
        let out = active.send_data(Bytes::from_static(b"wrap")).unwrap();
        let Output::Send(ref hdr, _) = out else {
            panic!("expected Send");
        };
        assert_eq!(hdr.tx_seq, 255);
        assert_eq!(active.tx_seq, 0);
    }

    // --- Connect request info payload ---

    #[test]
    fn connect_request_info_contains_window_and_callsigns() {
        let (user, node) = test_node_addrs();
        let (_, outputs) = Idle.connect(local_cid(), remote_id(), 7, user, node);
        let Output::Send(_, ref data) = outputs[0] else {
            panic!("expected Send");
        };
        assert_eq!(data.len(), 15);
        assert_eq!(data[0], 7);
    }

    // --- Ack after window opens ---

    #[test]
    fn ack_opens_window_for_send() {
        let mut active = Active {
            window_size: 1,
            ..test_active()
        };
        assert!(active.send_data(Bytes::from_static(b"a")).is_some());
        assert!(active.send_data(Bytes::from_static(b"b")).is_none());

        let ack = test_ack(&active, 1);
        active.on_info_ack(&ack);
        assert!(active.pending.is_empty());
        assert!(active.send_data(Bytes::from_static(b"c")).is_some());
    }

    // --- Stale ack with wrapping ---

    #[test]
    fn info_ack_stale_with_wrapping_ignored() {
        // Oldest pending=254. rx_seq=252: distance = 252-254 mod 256 = 254 > pending.len()=2.
        let mut active = Active {
            pending: VecDeque::from([
                (254, Bytes::from_static(b"x")),
                (255, Bytes::from_static(b"y")),
            ]),
            ..test_active()
        };
        let ack = test_ack(&active, 252);
        active.on_info_ack(&ack);
        assert_eq!(active.pending.len(), 2);
    }

    // --- Connect pending stores local circuit and window ---

    #[test]
    fn connect_pending_preserves_local_circuit() {
        let (user, node) = test_node_addrs();
        let (pending, _) = Idle.connect(local_cid(), remote_id(), 6, user, node);
        assert_eq!(pending.local, local_cid());
        assert_eq!(pending.window_size, 6);
        assert_eq!(pending.remote_id, remote_id());
    }

    // --- Receive data wraps rx_seq ---

    #[test]
    fn on_information_wraps_rx_seq() {
        let mut active = Active {
            rx_seq: 255,
            ..test_active()
        };
        let info_hdr = TransportHeader {
            circuit_index: active.local.index,
            circuit_id: active.local.id,
            tx_seq: 255,
            rx_seq: 0,
            opcode: Opcode::Information,
            more_follows: false,
            nak: false,
            choke: false,
        };
        let outputs = active.on_information(&info_hdr, Bytes::from_static(b"wrap"));
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, Output::Indication(Indication::Data { .. })))
        );
        assert_eq!(active.rx_seq, 0);
    }
}
