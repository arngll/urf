// SPDX-License-Identifier: MIT

//! The CONVERS conference as a task.
//!
//! Design: [convers](/docs/design/convers.md)
//!
//! The task owns the [`Conference`] and everyone it can reach: the
//! callers attached here, and the links to other conference hosts.
//! Nothing else touches either, so there are no locks — callers and
//! link tasks send commands and the task answers them.
//!
//! One task per configured link keeps that link up: it opens a
//! circuit, greets the far end as a host, relays lines until the
//! circuit ends, and opens it again after [`RELINK`].

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};

use crate::convers::{Conference, Host, Id, Say};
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

/// What the revision field of our greeting says.
const REVISION: &str = "1.0";

/// Commands sent to the conference task.
#[derive(Debug)]
pub enum Command {
    /// A caller arrived, reachable on `to_caller`.
    Arrived { to_caller: mpsc::Sender<String>, reply: oneshot::Sender<Id> },
    /// What a caller typed.
    Typed { id: Id, line: String },
    /// A caller went away.
    Left { id: Id },
    /// A link to another host came up, reachable on `to_host`.
    Linked { link: Id, to_host: mpsc::Sender<Bytes> },
    /// What another host told us.
    Told { link: Id, message: Host },
    /// A link went down.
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
    /// Join the conference, reachable on `to_caller`.
    ///
    /// Returns the name the conference holds this caller by, or
    /// `None` when the task is gone.
    pub async fn arrived(&self, to_caller: mpsc::Sender<String>) -> Option<Id> {
        let (reply, answer) = oneshot::channel();
        self.cmd_tx.send(Command::Arrived { to_caller, reply }).await.ok()?;
        answer.await.ok()
    }

    /// Give the conference a line this caller typed.
    pub async fn typed(&self, id: Id, line: String) {
        let _ = self.cmd_tx.send(Command::Typed { id, line }).await;
    }

    /// This caller is gone.
    pub async fn left(&self, id: Id) {
        let _ = self.cmd_tx.send(Command::Left { id }).await;
    }

    /// How many callers are in the conference here.
    pub async fn callers(&self) -> usize {
        let (reply, answer) = oneshot::channel();
        if self.cmd_tx.send(Command::Callers { reply }).await.is_err() {
            return 0;
        }
        answer.await.unwrap_or(0)
    }
}

/// Everyone the conference can reach.
#[derive(Default)]
struct Reach {
    /// Callers attached here, who are sent text.
    callers: BTreeMap<Id, mpsc::Sender<String>>,
    /// Links to other hosts, which are sent encoded host commands.
    hosts: BTreeMap<Id, mpsc::Sender<Bytes>>,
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
            host.clone(),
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
    let mut reach = Reach::default();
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
            Command::Arrived { to_caller, reply } => {
                let id = next;
                next += 1;
                reach.callers.insert(id, to_caller);
                if reply.send(id).is_err() {
                    reach.callers.remove(&id);
                    continue;
                }
                let said = conference.arrived(id);
                deliver(&mut conference, &mut reach, said, None).await;
            }
            Command::Typed { id, line } => {
                let said = conference.typed(id, &line);
                deliver(&mut conference, &mut reach, said, Some(id)).await;
            }
            Command::Left { id } => {
                let said = conference.left(id);
                deliver(&mut conference, &mut reach, said, Some(id)).await;
                reach.callers.remove(&id);
            }
            Command::Linked { link, to_host } => {
                reach.hosts.insert(link, to_host);
            }
            Command::Told { link, message } => {
                let said = conference.told(link, message);
                deliver(&mut conference, &mut reach, said, Some(link)).await;
            }
            Command::Unlinked { link } => {
                reach.hosts.remove(&link);
                let said = conference.unlinked(link);
                deliver(&mut conference, &mut reach, said, Some(link)).await;
            }
            Command::Callers { reply } => {
                let _ = reply.send(reach.callers.len());
            }
        }
    }
    log::info!("the conference is closing");
}

/// Say what the conference wants said.
///
/// A caller the conference has closed is dropped, which is what ends
/// their session: the mode sees its channel close.
async fn deliver(conference: &mut Conference, reach: &mut Reach, said: Vec<Say>, from: Option<Id>) {
    for one in said {
        match one {
            Say::To(id, text) => {
                if let Some(to) = reach.callers.get(&id)
                    && to.send(text).await.is_err()
                {
                    reach.callers.remove(&id);
                }
            }
            Say::Channel(channel, except, text) => {
                for id in conference.on(channel).into_iter().filter(|id| Some(*id) != except) {
                    if let Some(to) = reach.callers.get(&id)
                        && to.send(text.clone()).await.is_err()
                    {
                        reach.callers.remove(&id);
                    }
                }
            }
            Say::Hosts(message) => {
                let line = Bytes::from(message.encode());
                for (link, to) in reach.hosts.iter().filter(|(link, _)| Some(**link) != from) {
                    if to.send(line.clone()).await.is_err() {
                        log::debug!("link {link} is gone");
                    }
                }
            }
            Say::Close(id) => {
                reach.callers.remove(&id);
            }
        }
    }
}

/// Keep a link to another host up, opening it again when it is lost.
#[allow(clippy::too_many_arguments)]
async fn run_link(
    link: Id,
    dst: station::Id,
    local: station::Id,
    host: String,
    cmd_tx: mpsc::Sender<Command>,
    connector: Arc<dyn Connector>,
    cancel: tokio_util::sync::CancellationToken,
) {
    loop {
        match open(link, &dst, &local, &host, &cmd_tx, connector.as_ref(), &cancel).await {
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
/// The greeting is what says we are a host and not a person; the far
/// end learns that from ours, and we learn the same from theirs.
async fn open(
    link: Id,
    dst: &station::Id,
    local: &station::Id,
    host: &str,
    cmd_tx: &mpsc::Sender<Command>,
    connector: &dyn Connector,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), ConnectError> {
    let established =
        connector.connect(Endpoint::Netrom { dst: dst.clone(), user: local.clone() }).await?;
    let adapter = established.adapter;
    log::info!("the conference is linked to {dst}");

    let hello = Host::Hello { name: host.to_owned(), revision: REVISION.to_owned() };
    if adapter.send(Bytes::from(hello.encode())).await.is_err() {
        adapter.disconnect();
        return Ok(());
    }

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
                        if let Some(message) = crate::convers::protocol::host(&line)
                            && cmd_tx.send(Command::Told { link, message }).await.is_err()
                        {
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
