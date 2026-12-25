// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::fmt;
use std::os::fd::OwnedFd;
use std::pin::pin;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use super::endpoint::Ringer;
use super::{Calls, Error, Gone, Handle, Held, Registration, Renewal, Rung};
use crate::dial::{self, SocketPath};
use crate::handover::{self, MATCHED};
use crate::packet::calls::{Ax25, HandedCall, Netrom, Rose};
use crate::packet::wire::Malformed;

fn out_of_reach(why: impl fmt::Display) -> Error {
    Gone::OutOfReach(why.to_string()).into()
}

struct Expected {
    number: u64,
    connection: oneshot::Sender<OwnedFd>,
}

pub struct DescriptorSocket {
    expect: mpsc::UnboundedSender<Expected>,
}

impl Handle {
    pub async fn descriptor_socket(&self, at: &SocketPath) -> Result<DescriptorSocket, Error> {
        let mut socket = UnixStream::connect(at.path()).await.map_err(out_of_reach)?;
        let client = self.held().registration.client;
        socket.write_all(client.as_ref()).await.map_err(out_of_reach)?;
        let mut matched = [0; MATCHED.len()];
        if socket.read_exact(&mut matched).await.is_err() {
            return Err(Gone::Ended.into());
        }
        let (expect, expected) = mpsc::unbounded_channel();
        tokio::spawn(match_records(socket, expected));
        Ok(DescriptorSocket { expect })
    }

    pub async fn handed(connection: OwnedFd) -> Result<(Self, Handed), Error> {
        let stream = handover::stream(connection).map_err(out_of_reach)?;
        let channel = dial::over(stream);
        let (registration, handed) = Registration::open(&channel, 0).await?;
        let client = Self::new(channel, registration, Renewal::Never);
        let handed = handed.ok_or_else(|| Malformed::absent("handed"))?;
        let handed = Handed::new(client.held(), handed);
        Ok((client, handed))
    }
}

async fn match_records(socket: UnixStream, mut expected: mpsc::UnboundedReceiver<Expected>) {
    let mut waiting: BTreeMap<u64, oneshot::Sender<OwnedFd>> = BTreeMap::new();
    let mut record = pin!(handover::receive(&socket));
    loop {
        tokio::select! {
            biased;
            expected = expected.recv() => {
                let Some(Expected { number, connection }) = expected else { return };
                waiting.retain(|_, connection| !connection.is_closed());
                waiting.insert(number, connection);
            }
            received = &mut record => {
                match received {
                    Ok(Some(record)) => {
                        if let Some(connection) = waiting.remove(&record.number) {
                            let _ = connection.send(record.connection);
                        }
                    }
                    Ok(None) => return,
                    Err(why) => {
                        ::log::warn!("reading a descriptor socket: {why}");
                        return;
                    }
                }
                record.set(handover::receive(&socket));
            }
        }
    }
}

impl DescriptorSocket {
    pub fn is_closed(&self) -> bool {
        self.expect.is_closed()
    }

    pub async fn hand<P: Calls>(&self, rung: &mut Rung<P>) -> Result<OwnedFd, Error> {
        let call = rung.call.clone().ok_or(Gone::Ended)?;
        let (connection, passed) = oneshot::channel();
        let expected = Expected { number: rung.number(), connection };
        self.expect.send(expected).map_err(|_| Gone::Ended)?;
        let handed = hand_apart(call, passed).await;
        if handed.is_ok() {
            rung.call = None;
        }
        handed
    }
}

async fn hand_apart<P: Calls>(
    call: Ringer<P>,
    passed: oneshot::Receiver<OwnedFd>,
) -> Result<OwnedFd, Error> {
    let handing = tokio::spawn(async move {
        call.hand().await?;
        passed.await.map_err(|_| Gone::Ended.into())
    });
    handing.await.unwrap_or_else(|_| Err(Gone::Ended.into()))
}

#[derive(Debug)]
pub enum Handed {
    Ax25(Rung<Ax25>),
    Netrom(Rung<Netrom>),
    Rose(Rung<Rose>),
}

impl Handed {
    fn new(held: Held, call: HandedCall) -> Self {
        match call {
            HandedCall::Ax25(ring) => Self::Ax25(Rung::new(held, ring)),
            HandedCall::Netrom(ring) => Self::Netrom(Rung::new(held, ring)),
            HandedCall::Rose(ring) => Self::Rose(Rung::new(held, ring)),
        }
    }
}
