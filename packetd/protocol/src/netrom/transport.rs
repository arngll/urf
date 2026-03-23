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

    #[test]
    fn connect_lifecycle() {
        // Connect.
        let user = crate::netrom::header::NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        let node = crate::netrom::header::NodeAddress {
            id: station::Id::try_from("NJ7P-2").unwrap(),
        };
        let (pending, outputs) = Idle.connect(local_cid(), remote_id(), 4, user, node);
        assert_eq!(outputs.len(), 1);
        let Output::Send(ref hdr, _) = outputs[0] else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::ConnectRequest);

        // Connect-ack.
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

        // Send data.
        let mut active = active;
        let out = active.send_data(Bytes::from_static(b"hello")).unwrap();
        let Output::Send(ref hdr, ref data) = out else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::Information);
        assert_eq!(hdr.tx_seq, 0);
        assert_eq!(&data[..], b"hello");

        // Disconnect.
        let (pending, outputs) = active.disconnect();
        let Output::Send(ref hdr, _) = outputs[0] else {
            panic!("expected Send");
        };
        assert_eq!(hdr.opcode, Opcode::DisconnectRequest);

        // Disconnect-ack.
        let (_, outputs) = pending.on_disconnect_ack();
        assert!(outputs.contains(&Output::Indication(Indication::Disconnected)));
    }

    #[test]
    fn receive_data_and_ack() {
        let active = Active {
            local: local_cid(),
            remote: CircuitId { index: 10, id: 20 },
            tx_seq: 0,
            rx_seq: 0,
            window_size: 4,
            peer_choked: false,
            pending: VecDeque::new(),
        };
        let mut active = active;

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
        // Info-ack sent.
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
            local: local_cid(),
            remote: CircuitId { index: 10, id: 20 },
            tx_seq: 0,
            rx_seq: 0,
            window_size: 2,
            peer_choked: false,
            pending: VecDeque::new(),
        };

        assert!(active.send_data(Bytes::from_static(b"a")).is_some());
        assert!(active.send_data(Bytes::from_static(b"b")).is_some());
        assert!(active.send_data(Bytes::from_static(b"c")).is_none());
    }

    #[test]
    fn choke_blocks_send() {
        let mut active = Active {
            local: local_cid(),
            remote: CircuitId { index: 10, id: 20 },
            tx_seq: 0,
            rx_seq: 0,
            window_size: 4,
            peer_choked: true,
            pending: VecDeque::new(),
        };

        assert!(active.send_data(Bytes::from_static(b"blocked")).is_none());
    }

    // --- Connection refused ---

    #[test]
    fn connect_refused_via_choke() {
        let user = crate::netrom::header::NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        let node = crate::netrom::header::NodeAddress {
            id: station::Id::try_from("NJ7P-2").unwrap(),
        };
        let (pending, _) = Idle.connect(local_cid(), remote_id(), 4, user, node);

        // Connect-ack with choke=true → connection refused.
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
}
