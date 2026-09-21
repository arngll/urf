// SPDX-License-Identifier: MIT

//! MQTT monitor bridge.
//!
//! Subscribes to the node's monitor broadcast channel, decodes AX.25 frames
//! into human-readable form, and publishes them as JSON to an MQTT broker.
//! Also periodically publishes a status beacon.

use std::time::Duration;

use serde::Serialize;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use tokio::sync::broadcast;

use crate::core::events::Direction;
use crate::core::monitor;
use crate::core::monitor::MonitorFrame;
use crate::types::config::MqttConfig;
use crate::types::station;

use super::client::MqttClient;

/// JSON payload for each monitored AX.25 frame.
#[derive(Debug, Serialize)]
struct TracePayload {
    #[serde(rename = "from")]
    src: station::Id,
    #[serde(rename = "to")]
    dst: station::Id,
    digis: Vec<String>,
    frame_type: String,
    body: String,
    port: String,
    direction: String,
    timestamp: i64,
}

/// JSON payload for the status beacon.
#[derive(Debug, Serialize)]
struct StatusPayload {
    call: String,
    uptime_secs: u64,
    version: String,
}

/// JSON payload for session reports.
#[derive(Debug, Serialize)]
pub struct SessionPayload {
    pub call: String,
    pub event: String,
    pub port: String,
}

/// JSON payload for mail/BBS message events.
#[derive(Debug, Serialize)]
pub struct MailEventPayload {
    pub id: u32,
    pub size: usize,
    #[serde(rename = "type")]
    pub msg_type: String,
    pub to: String,
    pub from: String,
    pub subj: String,
    pub event: String,
}

/// Start the MQTT bridge as a background task.
///
/// Connects to the MQTT broker, subscribes to the node's monitor broadcast,
/// and publishes decoded frames as JSON. Auto-reconnects on failure.
/// Shuts down cleanly when `cancel` is triggered.
pub async fn start_mqtt_bridge(
    config: MqttConfig,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    node_id: String,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut uptime: u64 = 0;

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    log::info!("MQTT bridge: shutting down");
                    break;
                }
                result = run_bridge(&config, &monitor_tx, &node_id, &mut uptime) => {
                    match result {
                        Ok(()) => {
                            log::info!("MQTT bridge: disconnected cleanly");
                            break;
                        }
                        Err(e) => {
                            log::warn!("MQTT bridge: connection lost: {e}, reconnecting in 10s");
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    log::info!("MQTT bridge: shutting down");
                                    break;
                                }
                                _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                            }
                        }
                    }
                }
            }
        }
    })
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Run the bridge loop until an error occurs.
async fn run_bridge(
    config: &MqttConfig,
    monitor_tx: &broadcast::Sender<MonitorFrame>,
    node_id: &str,
    uptime: &mut u64,
) -> Result<(), Error> {
    let client_id = format!("noded-{node_id}");
    let mut mqtt =
        MqttClient::connect(&config.host, config.port, &client_id, &config.user, &config.password)
            .await?;

    log::info!("MQTT bridge: connected to {}:{}", config.host, config.port);

    // Subscribe to node monitor frames.
    let mut monitor_rx = monitor_tx.subscribe();

    let ping_interval = tokio::time::interval(Duration::from_secs(60));
    let status_interval = tokio::time::interval(Duration::from_secs(30 * 60));
    tokio::pin!(ping_interval);
    tokio::pin!(status_interval);

    // Send initial status beacon
    publish_status(&mut mqtt, node_id, *uptime).await?;

    loop {
        tokio::select! {
            result = monitor_rx.recv() => {
                match result {
                    Ok(frame) => {
                        if let Err(e) = publish_frame(&mut mqtt, node_id, &frame).await {
                            return Err(e.into());
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        log::debug!("MQTT bridge: skipped {n} monitor frames");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        log::info!("MQTT bridge: monitor channel closed");
                        return Ok(());
                    }
                }
            }

            _ = ping_interval.tick() => {
                mqtt.ping().await?;
                *uptime += 60;
            }

            _ = status_interval.tick() => {
                publish_status(&mut mqtt, node_id, *uptime).await?;
            }
        }
    }
}

async fn publish_frame(
    mqtt: &mut MqttClient,
    node_id: &str,
    frame: &MonitorFrame,
) -> Result<(), std::io::Error> {
    let dir = if frame.direction == Direction::Tx { "sent" } else { "rcvd" };

    // Publish decoded (bpqformat) trace
    let decoded =
        match monitor::decode_frame(&frame.raw, &frame.port, frame.direction, frame.timestamp) {
            Some(d) => d,
            None => return Ok(()), // Undecodable frame, skip
        };

    let payload = TracePayload {
        src: decoded.src,
        dst: decoded.dst,
        digis: decoded.digis.iter().map(ToString::to_string).collect(),
        frame_type: decoded.frame_type,
        body: decoded.body,
        port: frame.port.clone(),
        direction: dir.to_string(),
        timestamp: frame.timestamp.as_second(),
    };

    let json = serde_json::to_string(&payload).unwrap_or_default();

    let topic = format!("PACKETNODE/ax25/trace/bpqformat/{}/{}/{}", node_id, dir, frame.port,);
    mqtt.publish(&topic, json.as_bytes()).await?;

    // Also publish raw KISS frame
    let kiss_topic = format!("PACKETNODE/kiss/{}/{}/{}", node_id, dir, frame.port);
    mqtt.publish(&kiss_topic, &frame.raw).await
}

/// Publish a status beacon to `PACKETNODE/{call}`.
async fn publish_status(
    mqtt: &mut MqttClient,
    node_id: &str,
    uptime_secs: u64,
) -> Result<(), std::io::Error> {
    let payload = StatusPayload {
        call: node_id.to_string(),
        uptime_secs,
        version: env!("CARGO_PKG_VERSION").to_string(),
    };

    let json = serde_json::to_string(&payload).unwrap_or_default();

    let topic = format!("PACKETNODE/{node_id}");
    mqtt.publish(&topic, json.as_bytes()).await
}

/// Build a session report topic for `PACKETNODE/stats/session/{call}`.
pub fn build_session_topic(node_id: &str) -> String {
    format!("PACKETNODE/stats/session/{node_id}")
}

/// Build a mail event topic for `PACKETNODE/event/{call}/pmsg`.
pub fn build_mail_event_topic(node_id: &str) -> String {
    format!("PACKETNODE/event/{node_id}/pmsg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_payload_serializes() {
        let payload = TracePayload {
            src: station::Id::parse("N7LEM").unwrap(),
            dst: station::Id::parse("W1AW").unwrap(),
            digis: vec!["RELAY*".to_string()],
            frame_type: "<I C S0 R0>".to_string(),
            body: "Hello".to_string(),
            port: "vhf0".to_owned(),
            direction: "rcvd".to_string(),
            timestamp: 12345,
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"from\":\"N7LEM\""));
        assert!(json.contains("\"port\":\"vhf0\""));
        assert!(json.contains("\"direction\":\"rcvd\""));
    }

    #[test]
    fn status_payload_serializes() {
        let payload = StatusPayload {
            call: "N7LEM".to_string(),
            uptime_secs: 3600,
            version: "0.1.0".to_string(),
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"call\":\"N7LEM\""));
        assert!(json.contains("\"uptime_secs\":3600"));
        assert!(json.contains("\"version\":\"0.1.0\""));
    }

    #[test]
    fn session_payload_serializes() {
        let payload = SessionPayload {
            call: "N7LEM".to_string(),
            event: "connect".to_string(),
            port: "vhf0".to_owned(),
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"call\":\"N7LEM\""));
        assert!(json.contains("\"event\":\"connect\""));
    }

    #[test]
    fn mail_event_payload_serializes() {
        let payload = MailEventPayload {
            id: 42,
            size: 256,
            msg_type: "P".to_string(),
            to: "W1AW".to_string(),
            from: "N7LEM".to_string(),
            subj: "Test".to_string(),
            event: "newmsg".to_string(),
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"id\":42"));
        assert!(json.contains("\"type\":\"P\""));
        assert!(json.contains("\"event\":\"newmsg\""));
    }

    #[test]
    fn session_topic_format() {
        assert_eq!(build_session_topic("N7LEM"), "PACKETNODE/stats/session/N7LEM");
    }

    #[test]
    fn mail_event_topic_format() {
        assert_eq!(build_mail_event_topic("N7LEM"), "PACKETNODE/event/N7LEM/pmsg");
    }
}
