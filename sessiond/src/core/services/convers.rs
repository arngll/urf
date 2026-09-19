// SPDX-License-Identifier: MIT

//! The CONVERS conference as a task.
//!
//! Design: [convers](/docs/design/convers.md)
//!
//! The task owns the [`Conference`] and every circuit it can reach,
//! the people and the other conference hosts alike.  Nothing else
//! touches either, so there are no locks: sessions and link tasks
//! send commands and the task answers them.
//!
//! Which circuit holds which is not asked here.  A line goes to the
//! conference as it arrived, and the conference tells a host from a
//! person by what it sends.
//!
//! One task per configured link keeps that link up: it opens a
//! circuit, relays lines until it ends, and opens it again after
//! [`RELINK`].

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

use crate::convers::{Conference, Id, Say};
use crate::core::transport::{ConnectError, Connector, Endpoint};
use crate::protocol::transport::Received;
use crate::types::config::ConversConfig;
use crate::types::station;

/// Capacity for the conference command channel.
const CMD_CHANNEL_CAPACITY: usize = 64;

/// How much one caller or link holds before the task waits.
const QUEUE: usize = 64;

/// How long to wait before opening a link again.
const RELINK: std::time::Duration = std::time::Duration::from_secs(30);

/// Commands sent to the conference task.
#[derive(Debug)]
pub enum Command {
    /// A circuit arrived, reachable on `to_them`.
    Arrived { to_them: mpsc::Sender<Bytes>, reply: oneshot::Sender<Id> },
    /// A whole line off a circuit, from a caller or from a host.
    Arrival { id: Id, line: Vec<u8> },
    /// A circuit ended.
    Left { id: Id },
    /// A link this station opened came up, reachable on `to_host`.
    Linked { link: Id, to_host: mpsc::Sender<Bytes> },
    /// A link this station opened went down.
    Unlinked { link: Id },
    /// How many callers are in the conference here.
    Callers { reply: oneshot::Sender<usize> },
}

/// Clone-friendly handle for reaching the conference task.
#[derive(Debug, Clone)]
pub struct Handle {
    cmd_tx: mpsc::Sender<Command>,
}

impl Handle {
    /// A circuit arrived, reachable on `to_them`.
    ///
    /// Whether it holds a person or another host is not asked here:
    /// the conference learns that from what the circuit sends.
    pub async fn arrived(&self, to_them: mpsc::Sender<Bytes>) -> Option<Id> {
        let (reply, answer) = oneshot::channel();
        self.cmd_tx.send(Command::Arrived { to_them, reply }).await.ok()?;
        answer.await.ok()
    }

    /// A whole line off a circuit.
    pub async fn arrival(&self, id: Id, line: Vec<u8>) {
        let _ = self.cmd_tx.send(Command::Arrival { id, line }).await;
    }

    /// This circuit is gone.
    pub async fn left(&self, id: Id) {
        let _ = self.cmd_tx.send(Command::Left { id }).await;
    }

    /// How many circuits the conference holds.
    pub async fn callers(&self) -> usize {
        let (reply, answer) = oneshot::channel();
        if self.cmd_tx.send(Command::Callers { reply }).await.is_err() {
            return 0;
        }
        answer.await.unwrap_or(0)
    }
}

/// Spawn the conference task and the task for each configured link.
///
/// `host` is the name this conference goes by on the wire; the
/// station's callsign when the configuration names none.
pub fn spawn(
    config: &ConversConfig,
    local: station::Id,
    connector: Arc<dyn Connector>,
    cancel: tokio_util::sync::CancellationToken,
) -> Handle {
    let host =
        config.host.clone().unwrap_or_else(|| local.operator().to_string().to_ascii_lowercase());
    let conference = Conference::new(&host, config.channels.clone());

    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);

    // Links are named first, so a caller never takes a link's name.
    for (which, dst) in config.links.iter().enumerate() {
        let link = which as Id + 1;
        tokio::spawn(run_link(
            link,
            dst.clone(),
            local.clone(),
            cmd_tx.clone(),
            connector.clone(),
            cancel.clone(),
        ));
    }
    let first_caller = config.links.len() as Id + 1;

    tokio::spawn(run(conference, cmd_rx, first_caller, cancel));

    Handle { cmd_tx }
}

/// The conference task.
async fn run(
    mut conference: Conference,
    mut cmd_rx: mpsc::Receiver<Command>,
    first_caller: Id,
    cancel: tokio_util::sync::CancellationToken,
) {
    // Every circuit the conference can reach, person or host alike.
    let mut reach: BTreeMap<Id, mpsc::Sender<Bytes>> = BTreeMap::new();
    let mut next = first_caller;

    loop {
        let command = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            command = cmd_rx.recv() => match command {
                Some(command) => command,
                None => break,
            },
        };

        match command {
            Command::Arrived { to_them, reply } => {
                let id = next;
                next += 1;
                reach.insert(id, to_them);
                if reply.send(id).is_err() {
                    reach.remove(&id);
                    continue;
                }
                let said = conference.arrived(id);
                deliver(&mut conference, &mut reach, said, None).await;
            }
            Command::Arrival { id, line } => {
                let said = conference.arrived_on(id, &line);
                deliver(&mut conference, &mut reach, said, Some(id)).await;
            }
            Command::Left { id } => {
                let said = conference.left(id);
                deliver(&mut conference, &mut reach, said, Some(id)).await;
                reach.remove(&id);
            }
            Command::Linked { link, to_host } => {
                reach.insert(link, to_host);
                let said = conference.linked(link);
                deliver(&mut conference, &mut reach, said, None).await;
            }
            Command::Unlinked { link } => {
                reach.remove(&link);
                let said = conference.unlinked(link);
                deliver(&mut conference, &mut reach, said, Some(link)).await;
            }
            Command::Callers { reply } => {
                let _ = reply.send(reach.len());
            }
        }
    }
    log::info!("the conference is closing");
}

/// Say what the conference wants said.
///
/// A caller the conference has closed is dropped, which is what ends
/// their session: the mode sees its channel close.
async fn deliver(
    conference: &mut Conference,
    reach: &mut BTreeMap<Id, mpsc::Sender<Bytes>>,
    said: Vec<Say>,
    from: Option<Id>,
) {
    for one in said {
        match one {
            Say::To(id, text) => {
                say(reach, id, Bytes::from(crlf(&text))).await;
            }
            Say::Channel(channel, except, text) => {
                let line = Bytes::from(crlf(&text));
                for id in conference.on(channel).into_iter().filter(|id| Some(*id) != except) {
                    say(reach, id, line.clone()).await;
                }
            }
            Say::Hosts(message) => {
                let line = Bytes::from(message.encode());
                for id in conference.hosts().into_iter().filter(|id| Some(*id) != from) {
                    say(reach, id, line.clone()).await;
                }
            }
            Say::ToHost(id, message) => {
                say(reach, id, Bytes::from(message.encode())).await;
            }
            Say::Close(id) => {
                reach.remove(&id);
            }
        }
    }
}

/// Send one line to one circuit, forgetting a circuit that is gone.
async fn say(reach: &mut BTreeMap<Id, mpsc::Sender<Bytes>>, id: Id, line: Bytes) {
    if let Some(to) = reach.get(&id)
        && to.send(line).await.is_err()
    {
        reach.remove(&id);
    }
}

/// What a terminal expects at the end of a line.
fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// Keep a link to another host up, opening it again when it is lost.
#[allow(clippy::too_many_arguments)]
async fn run_link(
    link: Id,
    dst: station::Id,
    local: station::Id,
    cmd_tx: mpsc::Sender<Command>,
    connector: Arc<dyn Connector>,
    cancel: tokio_util::sync::CancellationToken,
) {
    loop {
        match open(link, &dst, &local, &cmd_tx, connector.as_ref(), &cancel).await {
            Ok(()) => log::info!("the conference link to {dst} ended"),
            Err(e) => log::warn!("the conference link to {dst} is not up: {e}"),
        }
        if cmd_tx.send(Command::Unlinked { link }).await.is_err() {
            return;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(RELINK) => {}
        }
    }
}

/// Open one link and relay it until it ends.
///
/// The conference greets the far end as the link comes up, which is
/// what says we are a host and not a person; this task only carries
/// the lines.
async fn open(
    link: Id,
    dst: &station::Id,
    local: &station::Id,
    cmd_tx: &mpsc::Sender<Command>,
    connector: &dyn Connector,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), ConnectError> {
    let established =
        connector.connect(Endpoint::Netrom { dst: dst.clone(), user: local.clone() }).await?;
    let adapter = established.adapter;
    log::info!("the conference is linked to {dst}");

    let (to_host, mut outbound) = mpsc::channel::<Bytes>(QUEUE);
    if cmd_tx.send(Command::Linked { link, to_host }).await.is_err() {
        adapter.disconnect();
        return Ok(());
    }

    let mut held = Vec::new();
    loop {
        tokio::select! {
            biased;

            () = cancel.cancelled() => break,

            outgoing = outbound.recv() => match outgoing {
                Some(line) => {
                    if adapter.send(line).await.is_err() {
                        break;
                    }
                }
                None => break,
            },

            incoming = adapter.recv() => match incoming {
                Ok(Received::Data(data)) => {
                    held.extend_from_slice(&data);
                    for line in lines(&mut held) {
                        if cmd_tx.send(Command::Arrival { id: link, line }).await.is_err() {
                            break;
                        }
                    }
                }
                Ok(Received::Reset(_) | Received::Closed(_)) | Err(_) => break,
            },
        }
    }
    adapter.disconnect();
    Ok(())
}

/// Take whole lines off the front of what has been read.
fn lines(held: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut whole = Vec::new();
    while let Some(end) = held.iter().position(|&b| b == b'\r' || b == b'\n') {
        let line: Vec<u8> = held.drain(..=end).collect();
        let line = line[..end].to_vec();
        if !line.is_empty() {
            whole.push(line);
        }
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_gives_up_only_whole_lines() {
        let mut held = b"/who\rhal".to_vec();
        assert_eq!(lines(&mut held), vec![b"/who".to_vec()]);
        assert_eq!(held, b"hal", "the rest waits for the end of its line");

        held.extend_from_slice(b"f\nboth\r\n");
        assert_eq!(lines(&mut held), vec![b"half".to_vec(), b"both".to_vec()]);
        assert!(held.is_empty(), "an empty line between terminators says nothing");
    }
}
