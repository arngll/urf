// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::time::Duration;

use rax25_wire::{Reply, Request};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;
use urf::packet;
use urf::retry::Backoff;

use crate::pair::{Cookie, End, Message, Received};
use crate::socket::{Call, Socket, Table, failed};

const BACKLOG: i32 = 64;
const FIRST_WAIT: Duration = Duration::from_millis(10);
const LONGEST_WAIT: Duration = Duration::from_secs(1);

pub(crate) fn attach(daemon: &urf::dial::Address) -> watch::Receiver<Option<packet::Handle>> {
    let (attached, packetd) = watch::channel(None);
    let channel = urf::dial::dial_lazy(daemon);
    tokio::spawn(async move {
        let handle = packet::Handle::attach(channel).await;
        tracing::info!("packetd attached");
        attached.send_replace(Some(handle));
    });
    packetd
}

pub(crate) fn start(
    path: &Path,
    packetd: watch::Receiver<Option<packet::Handle>>,
) -> io::Result<Table> {
    let listener = listen(path)?;
    let table = Table::start();
    let service = Service { table: table.clone(), packetd };
    tokio::spawn(service.accept(listener));
    Ok(table)
}

fn listen(path: &Path) -> io::Result<AsyncFd<OwnedFd>> {
    remove_stale(path)?;
    let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
    let listener =
        rustix::net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None)?;
    rustix::net::bind(&listener, &SocketAddrUnix::new(path)?)?;
    rustix::net::listen(&listener, BACKLOG)?;
    Ok(unsafe { AsyncFd::register(listener) }?)
}

fn remove_stale(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => {}
        Ok(_) => return Ok(()),
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(why) => return Err(why),
    }
    match probe(path) {
        Err(Errno::CONNREFUSED) => std::fs::remove_file(path),
        Err(errno) => Err(errno.into()),
        Ok(()) => {
            let taken = format!("{} accepts connections already", path.display());
            Err(io::Error::new(io::ErrorKind::AddrInUse, taken))
        }
    }
}

fn probe(path: &Path) -> Result<(), Errno> {
    let flags = SocketFlags::CLOEXEC;
    let probe = rustix::net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None)?;
    rustix::net::connect(&probe, &SocketAddrUnix::new(path)?)
}

#[derive(Clone)]
struct Service {
    table: Table,
    packetd: watch::Receiver<Option<packet::Handle>>,
}

struct Answer {
    reply: Reply<'static>,
    attached: Option<OwnedFd>,
}

impl Service {
    async fn accept(self, listener: AsyncFd<OwnedFd>) {
        let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
        let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
        loop {
            let accepted = listener
                .async_io(Interest::READABLE, |fd| Ok(rustix::net::accept_with(fd, flags)?))
                .await
                .and_then(End::new);
            match accepted {
                Ok(connection) => {
                    backoff.reset();
                    tokio::spawn(self.clone().exchange(connection));
                }
                Err(why) => {
                    tracing::warn!("accepting a connection: {why}");
                    tokio::time::sleep(backoff.wait()).await;
                }
            }
        }
    }

    async fn exchange(self, connection: End) {
        if let Err(why) = self.exchanged(&connection).await {
            tracing::debug!("an exchange failed: {why}");
        }
    }

    async fn exchanged(&self, connection: &End) -> io::Result<()> {
        let Received::Message(message) = connection.receive().await? else { return Ok(()) };
        let Answer { reply, attached } = self.answer(message).await;
        connection.send(&reply.write(), attached.as_ref().map(AsFd::as_fd)).await
    }

    async fn answer(&self, message: Message) -> Answer {
        let Message { data, attached } = message;
        let Ok(request) = Request::read(&data) else { return Answer::failed(Errno::PROTO) };
        match request {
            Request::Socket { domain, kind, protocol } => self.create(domain, kind, protocol).await,
            Request::Open { .. } => Answer::failed(Errno::NOENT),
            Request::Interface { .. } => Answer::failed(Errno::NODEV),
            Request::Call(call) => {
                Answer::replied(self.about(Call::new(call, &data), attached).await)
            }
        }
    }

    async fn create(&self, domain: i32, kind: i32, protocol: i32) -> Answer {
        let socket = match Socket::create(domain, kind, protocol) {
            Ok(socket) => socket,
            Err(errno) => return Answer::failed(errno),
        };
        if self.packetd.borrow().is_none() {
            return Answer::failed(Errno::NETDOWN);
        }
        match self.table.open(socket).await {
            Ok(program) => {
                Answer { reply: Reply::Done { result: 0, data: &[] }, attached: Some(program) }
            }
            Err(why) => Answer::failed(Errno::from_io_error(&why).unwrap_or(Errno::IO)),
        }
    }

    async fn about(&self, call: Call, attached: Option<OwnedFd>) -> Reply<'static> {
        let Some(presented) = attached else { return failed(Errno::NOTSOCK) };
        let cookie = match Cookie::of(&presented) {
            Ok(cookie) => cookie,
            Err(errno) => return failed(errno),
        };
        let Some(handle) = self.table.find(cookie).await else { return failed(Errno::NOTCONN) };
        handle.ask(call).await.unwrap_or_else(|| failed(Errno::NOTCONN))
    }
}

impl Answer {
    fn replied(reply: Reply<'static>) -> Self {
        Self { reply, attached: None }
    }

    fn failed(errno: Errno) -> Self {
        Self::replied(failed(errno))
    }
}

#[cfg(test)]
mod tests;
