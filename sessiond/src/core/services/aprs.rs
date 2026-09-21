// SPDX-License-Identifier: MIT

//! APRS CSP task and handle.
//!
//! The APRS engine runs as an independent task that exclusively owns the
//! [`Engine`].  All queries (HTTP routes, node commands) go through the
//! [`AprsHandle`], which sends typed commands over an `mpsc` channel and
//! receives replies via `oneshot` channels.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::aprs::engine::{Action, Engine};
use crate::aprs::station::Station;
use crate::types::station;

use crate::core::transport::{Connector, Datagram};

/// Channel capacity for the APRS command mailbox.
const APRS_CHANNEL_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AprsError {
    #[error("the APRS task is gone")]
    Gone,
}

/// Commands sent to the APRS task via [`AprsHandle`].
enum AprsCommand {
    Stations {
        reply: oneshot::Sender<Vec<Station>>,
    },
    Station {
        call: String,
        reply: oneshot::Sender<Option<Station>>,
    },
    MessagesPending {
        reply: oneshot::Sender<usize>,
    },
    SendMessage {
        addressee: String,
        text: String,
        reply: oneshot::Sender<String>,
    },
    /// Inbound TNC2 line received from APRS-IS.
    IsLine(String),
}

/// Cloneable handle for querying the APRS task.
#[derive(Clone)]
pub struct AprsHandle {
    tx: mpsc::Sender<AprsCommand>,
}

impl AprsHandle {
    /// Every station heard, the most recently heard first.
    pub async fn stations(&self) -> Result<Vec<Station>, AprsError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::Stations { reply }).await.map_err(|_| AprsError::Gone)?;
        rx.await.map_err(|_| AprsError::Gone)
    }

    pub async fn station(&self, call: &str) -> Result<Option<Station>, AprsError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(AprsCommand::Station { call: call.to_owned(), reply })
            .await
            .map_err(|_| AprsError::Gone)?;
        rx.await.map_err(|_| AprsError::Gone)
    }

    pub async fn messages_pending(&self) -> Result<usize, AprsError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(AprsCommand::MessagesPending { reply }).await.map_err(|_| AprsError::Gone)?;
        rx.await.map_err(|_| AprsError::Gone)
    }

    /// Queue an APRS message to `addressee`; the number it goes out with.
    pub async fn send_message(&self, addressee: String, text: String) -> Result<String, AprsError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(AprsCommand::SendMessage { addressee, text, reply })
            .await
            .map_err(|_| AprsError::Gone)?;
        rx.await.map_err(|_| AprsError::Gone)
    }

    /// Feed an inbound TNC2 line from the APRS-IS server into the engine.
    pub fn send_is_line(&self, line: String) {
        let _ = self.tx.try_send(AprsCommand::IsLine(line));
    }
}

/// Spawn the APRS task and return a handle.
///
/// The task exclusively owns the [`Engine`] and services both the 1 Hz
/// tick (beacons, aging, message retries) and query commands from callers.
/// RF transmission goes through the protocol-engine [`Connector`].
pub fn spawn(
    engine: Engine,
    connector: Arc<dyn Connector>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    datagrams: broadcast::Receiver<Datagram>,
    cancel: CancellationToken,
) -> AprsHandle {
    let (tx, rx) = mpsc::channel(APRS_CHANNEL_CAPACITY);
    tokio::spawn(run_aprs_task(engine, connector, aprs_is_tx, rx, Some(datagrams), cancel));
    AprsHandle { tx }
}

async fn overheard(
    datagrams: &mut Option<broadcast::Receiver<Datagram>>,
) -> Result<Datagram, broadcast::error::RecvError> {
    match datagrams {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Get the current Unix timestamp.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Dispatch actions produced by the engine to the IO layer.
async fn dispatch_actions(
    actions: Vec<Action>,
    src: &str,
    dst: &str,
    connector: &dyn Connector,
    aprs_is_tx: &Option<mpsc::Sender<String>>,
) {
    for action in actions {
        match action {
            Action::SendToIs { line } => {
                if let Some(tx) = aprs_is_tx
                    && tx.try_send(line).is_err()
                {
                    log::warn!("APRS-IS: channel full, line dropped");
                }
            }
            Action::TransmitRf { port, info } => {
                if crate::core::transport::numbered(&connector.ports(), &port).is_none() {
                    log::debug!("APRS RF: this engine offers no port named {port:?}");
                    continue;
                }
                let Ok(src_id) = station::Id::parse(src) else {
                    log::warn!("APRS RF: invalid source callsign {src:?}");
                    continue;
                };
                let Ok(dst_id) = station::Id::parse(dst) else {
                    log::warn!("APRS RF: invalid dst {dst:?}");
                    continue;
                };
                if let Err(e) =
                    connector.send_ui(&port, src_id, dst_id, &[], Bytes::from(info)).await
                {
                    log::debug!("APRS RF transmit failed: {e}");
                }
            }
            Action::MessageDelivered { msg_no } => {
                log::debug!("APRS message {msg_no} delivered");
            }
            Action::MessageTimedOut { msg_no } => {
                log::info!("APRS message {msg_no} timed out");
            }
        }
    }
}

/// Run the APRS task.
///
/// Owns the engine exclusively.  Services both the 1 Hz tick and command
/// queries from the handle.
async fn run_aprs_task(
    mut engine: Engine,
    connector: Arc<dyn Connector>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    mut cmd_rx: mpsc::Receiver<AprsCommand>,
    mut datagrams: Option<broadcast::Receiver<Datagram>>,
    cancel: CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;

    loop {
        tokio::select! {
            biased;

            _ = cancel.cancelled() => break,

            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    AprsCommand::Stations { reply } => {
                        let stations = engine.stations.all_stations().into_iter().cloned().collect();
                        let _ = reply.send(stations);
                    }
                    AprsCommand::Station { call, reply } => {
                        let _ = reply.send(engine.stations.get(&call).cloned());
                    }
                    AprsCommand::MessagesPending { reply } => {
                        let _ = reply.send(engine.messages.pending_count());
                    }
                    AprsCommand::SendMessage { addressee, text, reply } => {
                        let _ = reply.send(engine.queue_message(&addressee, &text, unix_now()));
                    }
                    AprsCommand::IsLine(line) => {
                        let now = unix_now();
                        let cfg = engine.config();
                        let src = cfg.id.clone();
                        let dst = cfg.dst.clone();
                        let actions = engine.process_is_packet(&line, now);
                        dispatch_actions(actions, &src, &dst, connector.as_ref(), &aprs_is_tx).await;
                    }
                }
            }

            _ = tick.tick() => {
                let now = unix_now();
                let cfg = engine.config();
                let src = cfg.id.clone();
                let dst = cfg.dst.clone();
                let actions = engine.tick(now);
                dispatch_actions(actions, &src, &dst, connector.as_ref(), &aprs_is_tx).await;
            }

            heard = overheard(&mut datagrams) => match heard {
                Ok(Datagram::Ui { pid: 0xF0, port, src, dst, via, payload, at }) => {
                    let path: Vec<String> = via.iter().map(ToString::to_string).collect();
                    let when = u64::try_from(at.as_second()).unwrap_or_default();
                    let actions = engine.process_rf_frame(
                        &src.to_string(), &dst.to_string(), &path, &payload, &port, when,
                    );
                    let cfg = engine.config();
                    let (own, to) = (cfg.id.clone(), cfg.dst.clone());
                    dispatch_actions(actions, &own, &to, connector.as_ref(), &aprs_is_tx).await;
                }
                Ok(Datagram::Ui { .. } | Datagram::Arngll { .. }) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    log::warn!("APRS fell behind the engine's datagrams, dropped {n}");
                }
                Err(broadcast::error::RecvError::Closed) => datagrams = None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aprs::config::Config;
    use tokio_util::sync::CancellationToken;

    fn test_config() -> Config {
        Config {
            id: "N0CALL-5".to_string(),
            beacon: Some(crate::aprs::config::AprsBeacon {
                interval: Duration::from_secs(60),
                ..crate::aprs::config::AprsBeacon::new(crate::aprs::config::Position::new(
                    42.0, -72.0,
                ))
            }),
            ..Default::default()
        }
    }

    fn unattached() -> Arc<dyn Connector> {
        Arc::new(crate::core::transport::Unattached)
    }

    #[tokio::test]
    async fn a_datagram_heard_on_rf_reaches_the_station_database() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let (datagrams, rx) = broadcast::channel(4);
        let handle = spawn(engine, unattached(), None, rx, cancel.clone());

        datagrams
            .send(Datagram::Ui {
                port: "vhf0".to_owned(),
                src: station::Id::parse("W1AW").unwrap(),
                dst: station::Id::parse("APRS").unwrap(),
                via: Vec::new(),
                pid: 0xF0,
                payload: Bytes::from_static(b"!4200.00N/07200.00W#"),
                at: jiff::Timestamp::from_second(1_800_000_000).unwrap(),
            })
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let stations = loop {
            let stations = handle.stations().await.unwrap();
            if !stations.is_empty() || tokio::time::Instant::now() > deadline {
                break stations;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(stations.len(), 1);
        assert_eq!(stations[0].id, "W1AW");
        assert_eq!(stations[0].last_port, "vhf0");
        assert_eq!(stations[0].packet_count, 1);
        assert_eq!(stations[0].pos, Some(crate::aprs::types::Position::new(42.0, -72.0)));
        assert_eq!(stations[0].symbol, Some(crate::aprs::types::Symbol::new(b'/', b'#')));
        assert_eq!(handle.station("W1AW").await.unwrap().map(|st| st.id), Some("W1AW".to_owned()));

        cancel.cancel();
    }

    #[tokio::test]
    async fn a_fresh_task_has_heard_no_one_and_holds_no_messages() {
        let engine = Engine::new(test_config());
        let cancel = CancellationToken::new();
        let handle = spawn(engine, unattached(), None, broadcast::channel(1).1, cancel.clone());

        assert_eq!(handle.stations().await.unwrap(), Vec::new());
        assert_eq!(handle.station("W1AW").await.unwrap(), None);
        assert_eq!(handle.messages_pending().await.unwrap(), 0);

        cancel.cancel();
        while handle.stations().await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(handle.stations().await, Err(AprsError::Gone));
    }
}
