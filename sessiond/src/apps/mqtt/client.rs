// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Minimal MQTT 3.1.1 client (publish-only, QoS 0).
//!
//! Hand-coded packet encoding for CONNECT, PUBLISH, PINGREQ, and DISCONNECT.
//! No external MQTT library dependency. Only supports QoS 0 publishing
//! which is sufficient for monitor trace output.

use std::io;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// MQTT packet type constants (high nibble of fixed header byte 0).
const CONNECT: u8 = 0x10;
const CONNACK: u8 = 0x20;
const PUBLISH: u8 = 0x30;
const PINGREQ: u8 = 0xC0;
const PINGRESP: u8 = 0xD0;
const DISCONNECT: u8 = 0xE0;

/// A minimal MQTT 3.1.1 client for QoS 0 publishing.
pub struct MqttClient {
    stream: TcpStream,
}

impl MqttClient {
    /// Connect to an MQTT broker and perform the CONNECT/CONNACK handshake.
    pub async fn connect(
        host: &str,
        port: u16,
        client_id: &str,
        user: &str,
        pass: &str,
    ) -> io::Result<Self> {
        let stream = TcpStream::connect((host, port)).await?;
        let mut client = Self { stream };

        let packet = build_connect_packet(client_id, user, pass);
        client.stream.write_all(&packet).await?;

        // Wait for CONNACK (4 bytes: fixed header + remaining length + 2 variable bytes)
        let mut buf = [0u8; 4];
        client.stream.read_exact(&mut buf).await?;

        if buf[0] & 0xF0 != CONNACK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected CONNACK, got 0x{:02X}", buf[0]),
            ));
        }

        // CONNACK variable header: [session_present, return_code]
        let return_code = buf[3];
        if return_code != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("MQTT CONNACK return code: {return_code}"),
            ));
        }

        Ok(client)
    }

    /// Publish a message to a topic (QoS 0, no retain).
    pub async fn publish(&mut self, topic: &str, payload: &[u8]) -> io::Result<()> {
        let packet = build_publish_packet(topic, payload);
        self.stream.write_all(&packet).await
    }

    /// Send a PINGREQ to keep the connection alive.
    pub async fn ping(&mut self) -> io::Result<()> {
        self.stream.write_all(&[PINGREQ, 0x00]).await?;

        // Read PINGRESP (2 bytes)
        let mut buf = [0u8; 2];
        match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.stream.read_exact(&mut buf),
        )
        .await
        {
            Ok(Ok(_)) => {
                if buf[0] & 0xF0 != PINGRESP {
                    log::debug!("MQTT: unexpected response to PINGREQ: 0x{:02X}", buf[0]);
                }
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "MQTT PINGRESP timeout")),
        }
    }

    /// Send DISCONNECT and close the TCP connection.
    pub async fn disconnect(mut self) {
        let _ = self.stream.write_all(&[DISCONNECT, 0x00]).await;
        let _ = self.stream.shutdown().await;
    }
}

/// Encode MQTT remaining length as 1-4 variable-length bytes.
fn encode_remaining_length(mut length: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4);
    loop {
        let mut encoded_byte = (length % 128) as u8;
        length /= 128;
        if length > 0 {
            encoded_byte |= 0x80;
        }
        bytes.push(encoded_byte);
        if length == 0 {
            break;
        }
    }
    bytes
}

/// Build an MQTT CONNECT packet.
fn build_connect_packet(client_id: &str, user: &str, pass: &str) -> Vec<u8> {
    // Variable header: protocol name + level + flags + keepalive
    let protocol_name = b"\x00\x04MQTT";
    let protocol_level: u8 = 4; // MQTT 3.1.1
    let keepalive: u16 = 60;

    let has_user = !user.is_empty();
    let has_pass = has_user && !pass.is_empty();

    let mut connect_flags: u8 = 0x02; // Clean Session
    if has_user {
        connect_flags |= 0x80; // Username flag
    }
    if has_pass {
        connect_flags |= 0x40; // Password flag
    }

    // Calculate remaining length
    let mut remaining = protocol_name.len() // 6
        + 1  // protocol level
        + 1  // connect flags
        + 2  // keepalive
        + 2 + client_id.len(); // client ID (length-prefixed)

    if has_user {
        remaining += 2 + user.len();
    }
    if has_pass {
        remaining += 2 + pass.len();
    }

    let mut packet = Vec::with_capacity(1 + 4 + remaining);

    // Fixed header
    packet.push(CONNECT);
    packet.extend_from_slice(&encode_remaining_length(remaining));

    // Variable header
    packet.extend_from_slice(protocol_name);
    packet.push(protocol_level);
    packet.push(connect_flags);
    packet.extend_from_slice(&keepalive.to_be_bytes());

    // Payload: client ID
    packet.extend_from_slice(&(client_id.len() as u16).to_be_bytes());
    packet.extend_from_slice(client_id.as_bytes());

    // Payload: username (if present)
    if has_user {
        packet.extend_from_slice(&(user.len() as u16).to_be_bytes());
        packet.extend_from_slice(user.as_bytes());
    }

    // Payload: password (if present)
    if has_pass {
        packet.extend_from_slice(&(pass.len() as u16).to_be_bytes());
        packet.extend_from_slice(pass.as_bytes());
    }

    packet
}

/// Build an MQTT PUBLISH packet (QoS 0, no retain, no packet ID).
fn build_publish_packet(topic: &str, payload: &[u8]) -> Vec<u8> {
    let remaining = 2 + topic.len() + payload.len();

    let mut packet = Vec::with_capacity(1 + 4 + remaining);

    // Fixed header: PUBLISH, QoS 0, no retain, no dup
    packet.push(PUBLISH);
    packet.extend_from_slice(&encode_remaining_length(remaining));

    // Variable header: topic name (length-prefixed)
    packet.extend_from_slice(&(topic.len() as u16).to_be_bytes());
    packet.extend_from_slice(topic.as_bytes());

    // Payload
    packet.extend_from_slice(payload);

    packet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_length_single_byte() {
        assert_eq!(encode_remaining_length(0), vec![0]);
        assert_eq!(encode_remaining_length(127), vec![127]);
    }

    #[test]
    fn remaining_length_two_bytes() {
        // 128 = 0x00 | 0x80, 0x01
        assert_eq!(encode_remaining_length(128), vec![0x80, 0x01]);
        // 16383 = 0xFF, 0x7F
        assert_eq!(encode_remaining_length(16383), vec![0xFF, 0x7F]);
    }

    #[test]
    fn remaining_length_three_bytes() {
        // 16384 = 0x80, 0x80, 0x01
        assert_eq!(encode_remaining_length(16384), vec![0x80, 0x80, 0x01]);
    }

    #[test]
    fn connect_packet_no_auth() {
        let packet = build_connect_packet("test-client", "", "");

        assert_eq!(packet[0], CONNECT);
        // Check protocol name
        assert_eq!(&packet[2..8], b"\x00\x04MQTT");
        // Protocol level
        assert_eq!(packet[8], 4);
        // Connect flags: clean session only (0x02)
        assert_eq!(packet[9], 0x02);
    }

    #[test]
    fn connect_packet_with_auth() {
        let packet = build_connect_packet("client", "myuser", "mypass");

        assert_eq!(packet[0], CONNECT);
        // Connect flags: clean session + username + password
        assert_eq!(packet[9], 0x02 | 0x80 | 0x40);

        // Verify the packet contains the username and password
        let packet_str = String::from_utf8_lossy(&packet);
        assert!(packet_str.contains("myuser"));
        assert!(packet_str.contains("mypass"));
    }

    #[test]
    fn publish_packet_structure() {
        let packet = build_publish_packet("test/topic", b"hello");

        assert_eq!(packet[0], PUBLISH);

        // Remaining length: 2 + 10 + 5 = 17
        assert_eq!(packet[1], 17);

        // Topic length (big-endian u16)
        assert_eq!(packet[2], 0);
        assert_eq!(packet[3], 10);

        // Topic
        assert_eq!(&packet[4..14], b"test/topic");

        // Payload
        assert_eq!(&packet[14..], b"hello");
    }

    #[test]
    fn publish_empty_payload() {
        let packet = build_publish_packet("t", &[]);
        assert_eq!(packet[0], PUBLISH);
        // Remaining: 2 + 1 + 0 = 3
        assert_eq!(packet[1], 3);
        // Total length: 1 (type) + 1 (remaining len) + 2 (topic len) + 1 (topic) = 5
        assert_eq!(packet.len(), 5);
        // Topic is "t"
        assert_eq!(packet[4], b't');
    }
}
