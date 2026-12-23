// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rax25_wire::{Call, Interrupted, Monotonic, Reply, Request};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt};
use rustix::process::Uid;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;
use urf::packet;
use urf::retry::Backoff;

use crate::files::Files;
use crate::interfaces::{Index, Interface, Interfaces, Ports, requested_mtu};
use crate::linux::{self, Ifreq, Ioctl};
use crate::pair::{Cookie, End, Incoming, Message, Received};
use crate::socket::{Handle, Host, Privilege, Socket, Table};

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
    host: Host,
    interfaces: watch::Sender<Arc<Interfaces>>,
    packetd: watch::Receiver<Option<packet::Handle>>,
) -> io::Result<Table> {
    let listener = listen(path)?;
    let configured = host.interfaces();
    let associations = host.associations.clone();
    let table = Table::start(host);
    let files = Files::start(configured, associations, table.clone(), packetd.clone());
    let service = Service { table: table.clone(), files, interfaces, packetd };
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
    // SAFETY: `listener` is an open `OwnedFd` that we give to the `AsyncFd`, so
    // it stays open as long as the `AsyncFd` does and always names the same
    // socket.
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
            let taken =
                format!("another process is already accepting connections on {}", path.display());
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
    files: Files,
    interfaces: watch::Sender<Arc<Interfaces>>,
    packetd: watch::Receiver<Option<packet::Handle>>,
}

struct Connection {
    end: End,
    uid: Uid,
}

struct Response {
    reply: Reply,
    attached: Option<OwnedFd>,
}

struct AskerGone;

impl Service {
    async fn accept(self, listener: AsyncFd<OwnedFd>) {
        let flags = SocketFlags::NONBLOCK | SocketFlags::CLOEXEC;
        let mut backoff = Backoff::doubling(FIRST_WAIT, LONGEST_WAIT);
        loop {
            let accepted = listener
                .async_io(Interest::READABLE, |fd| Ok(rustix::net::accept_with(fd, flags)?))
                .await
                .and_then(Connection::new);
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

    async fn exchange(self, mut connection: Connection) {
        let uid = connection.uid;
        let message = match connection.end.incoming.receive().await {
            Ok(Received::Message(message)) => message,
            Ok(Received::Closed) => return,
            Err(why) => {
                tracing::debug!("uid {}: reading a request: {why}", uid.as_raw());
                return;
            }
        };
        let Message { data, attached } = message;
        let asker = &mut connection.end.incoming;
        let (kind, response) = match Request::read(&data) {
            Ok(request) => {
                (<&str>::from(&request), self.respond(request, attached, uid, asker).await)
            }
            Err(_) => ("unreadable", Ok(Response::failed(Errno::PROTO))),
        };
        let Ok(Response { reply, attached }) = response else {
            tracing::debug!(
                "uid {}: closed its connection before the reply to its {kind} request",
                uid.as_raw()
            );
            return;
        };
        let attached = attached.as_ref().map(AsFd::as_fd);
        if let Err(why) = connection.end.outgoing.send(&reply.write(), attached).await {
            tracing::debug!("uid {}: replying to a {kind} request: {why}", uid.as_raw());
            return;
        }
        let _ = connection.end.incoming.closed().await;
    }

    async fn respond(
        &self,
        request: Request,
        attached: Vec<OwnedFd>,
        uid: Uid,
        asker: &mut Incoming,
    ) -> Result<Response, AskerGone> {
        Ok(match request {
            Request::Socket { domain, kind, protocol } => {
                self.create(domain, kind, protocol, Privilege::new(uid)).await
            }
            Request::Open { path } => match self.files.open(&path).await {
                Ok(file) => Response::attaching(file),
                Err(errno) => Response::failed(errno),
            },
            Request::Interface { request, argument } => {
                self.interface_ioctl(request, &argument, uid).await
            }
            Request::EmptyRead { peeked, entered } => {
                let presented = attached.into_iter().next();
                Response::replied(self.empty_read(peeked, entered, presented).await)
            }
            Request::GiveBack => Response::replied(self.give_back(attached, uid).await),
            Request::Call(call) => {
                let presented = attached.into_iter().next();
                Response::replied(self.forward_call(call, presented, uid, asker).await?)
            }
        })
    }

    async fn create(
        &self,
        domain: i32,
        kind: i32,
        protocol: i32,
        privilege: Privilege,
    ) -> Response {
        let socket = match Socket::create(domain, kind, protocol, privilege) {
            Ok(socket) => socket,
            Err(errno) => return Response::failed(errno),
        };
        if let Ports::OutOfReach = self.ports().await {
            return Response::failed(Errno::NETDOWN);
        }
        match self.table.open(socket).await {
            Ok(program) => Response::attaching(program),
            Err(why) => Response::failed(linux::errno_of_io(&why)),
        }
    }

    async fn interface_ioctl(&self, request: u64, argument: &[u8], uid: Uid) -> Response {
        let interfaces = self.interfaces.borrow().clone();
        if request == libc::SIOCGIFCONF {
            return interface_list(&interfaces);
        }
        let asked = interface_request(&interfaces, request, argument);
        let (ioctl, ifreq, interface) = match asked {
            Ok(request) => request,
            Err(errno) => return Response::failed(errno),
        };
        match ioctl {
            Ioctl::HardwareAddress => {
                reply_with(&ifreq.with_hardware_address(interface.addressing.address()))
            }
            Ioctl::Flags => reply_with(&ifreq.with_flags(self.flags(interface).await)),
            Ioctl::Index => reply_with(&ifreq.with_index(interface.index.get())),
            Ioctl::Name => reply_with(&ifreq.with_name(&interface.name)),
            Ioctl::Mtu => reply_with(&ifreq.with_mtu(interface.mtu)),
            Ioctl::SetHardwareAddress => accept_if_unchanged(
                &ifreq.hardware_address(),
                &Some(interface.addressing.address()),
            ),
            Ioctl::SetFlags => accept_if_unchanged(&ifreq.flags(), &self.flags(interface).await),
            Ioctl::SetMtu => {
                let requested = requested_mtu(&ifreq, Privilege::new(uid));
                let set = requested.map(|mtu| self.set_mtu(interface.index, mtu));
                Response::replied(Reply::from_result(set.map(|()| Vec::new())))
            }
            Ioctl::SetAddress => Response::failed(Errno::PERM),
        }
    }

    fn set_mtu(&self, index: Index, mtu: u32) {
        self.interfaces.send_modify(|interfaces| Arc::make_mut(interfaces).set_mtu(index, mtu));
    }

    async fn flags(&self, interface: &Interface) -> i16 {
        let state = interface.state(&self.ports().await);
        linux::flags(&interface.addressing, state)
    }

    async fn ports(&self) -> Ports {
        let Some(packetd) = self.packetd.borrow().clone() else { return Ports::OutOfReach };
        match packetd.ports().await {
            Ok(ports) => Ports::Listed(ports.into_iter().map(|port| port.name).collect()),
            Err(why) => {
                tracing::debug!("asking packetd for its ports: {why}");
                Ports::OutOfReach
            }
        }
    }

    async fn forward_call(
        &self,
        call: Call,
        attached: Option<OwnedFd>,
        uid: Uid,
        asker: &mut Incoming,
    ) -> Result<Reply, AskerGone> {
        let handle = match self.presented(attached).await {
            Ok(handle) => handle,
            Err(errno) => return Ok(Reply::failed(errno)),
        };
        let mut asked = handle.ask(call, uid).await;
        loop {
            let message = tokio::select! {
                reply = asked.reply() => return Ok(reply),
                received = asker.receive() => match received {
                    Ok(Received::Message(message)) => message,
                    Ok(Received::Closed) | Err(_) => return Err(AskerGone),
                },
            };
            match Interrupted::read(&message.data) {
                Ok(Interrupted) => asked.interrupt(),
                Err(why) => {
                    tracing::debug!("uid {}: a message behind a request: {why}", uid.as_raw());
                }
            }
        }
    }

    async fn empty_read(
        &self,
        peeked: bool,
        entered: Monotonic,
        attached: Option<OwnedFd>,
    ) -> Reply {
        let handle = match self.presented(attached).await {
            Ok(handle) => handle,
            Err(errno) => return Reply::failed(errno),
        };
        handle.empty_read(peeked, entered).await.unwrap_or_else(|| Reply::failed(Errno::NOTCONN))
    }

    async fn give_back(&self, attached: Vec<OwnedFd>, uid: Uid) -> Reply {
        let Ok([listening, call]) = <[OwnedFd; 2]>::try_from(attached) else {
            return Reply::failed(Errno::NOTSOCK);
        };
        let found = async {
            let listening = self.presented(Some(listening)).await?;
            let given = self.table.find(Cookie::of(&call)?).await.ok_or(Errno::NOTCONN)?;
            let caller = given.peer(uid).await?;
            Ok((listening, caller))
        };
        match found.await {
            Ok((listening, caller)) => listening.give_back(caller, call).await,
            Err(errno) => Reply::failed(errno),
        }
    }

    async fn presented(&self, attached: Option<OwnedFd>) -> Result<Handle, Errno> {
        let presented = attached.ok_or(Errno::NOTSOCK)?;
        let cookie = Cookie::of(presented)?;
        self.table.find(cookie).await.ok_or(Errno::NOTCONN)
    }
}

impl Connection {
    fn new(fd: OwnedFd) -> io::Result<Self> {
        let uid = sockopt::socket_peercred(&fd)?.uid;
        Ok(Self { end: End::new(fd)?, uid })
    }
}

fn interface_request<'a>(
    interfaces: &'a Interfaces,
    request: u64,
    argument: &[u8],
) -> Result<(Ioctl, Ifreq, &'a Interface), Errno> {
    let ioctl = Ioctl::read(request)?;
    let ifreq = Ifreq::read(argument)?;
    let interface = interfaces.for_ioctl(ioctl, &ifreq).ok_or(Errno::NODEV)?;
    Ok((ioctl, ifreq, interface))
}

fn interface_list(interfaces: &Interfaces) -> Response {
    let mut listed = Vec::new();
    for interface in interfaces.iter() {
        listed.extend_from_slice(Ifreq::listed(&interface.name).as_bytes());
    }
    Response::replied(Reply::done(listed))
}

fn reply_with(ifreq: &Ifreq) -> Response {
    Response::replied(Reply::done(ifreq.as_bytes().to_vec()))
}

fn accept_if_unchanged<T: PartialEq>(asked: &T, current: &T) -> Response {
    if asked == current {
        Response::replied(Reply::done(Vec::new()))
    } else {
        Response::failed(Errno::PERM)
    }
}

impl Response {
    fn replied(reply: Reply) -> Self {
        Self { reply, attached: None }
    }

    fn attaching(attached: OwnedFd) -> Self {
        Self { reply: Reply::done(Vec::new()), attached: Some(attached) }
    }

    fn failed(errno: Errno) -> Self {
        Self::replied(Reply::failed(errno))
    }
}

#[cfg(test)]
mod tests;
