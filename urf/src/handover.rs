// SPDX-License-Identifier: ISC

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use rustix::io::{Errno, FdFlags};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use tokio::io::{AsyncRead, AsyncWrite, Interest, ReadBuf};
use tokio::net::UnixStream;
use tonic::transport::server::Connected;

pub const MATCHED: [u8; 1] = [0];

const RECORD: usize = size_of::<u64>();
const ONE_DESCRIPTOR: usize = rustix::cmsg_space!(ScmRights(1));

#[cfg(target_os = "linux")]
const CLOSED_ON_EXEC: RecvFlags = RecvFlags::CMSG_CLOEXEC;
#[cfg(not(target_os = "linux"))]
const CLOSED_ON_EXEC: RecvFlags = RecvFlags::empty();

#[derive(Debug)]
pub struct Record {
    pub number: u64,
    pub connection: OwnedFd,
}

pub fn send(socket: &UnixStream, number: u64, connection: BorrowedFd<'_>) -> io::Result<()> {
    let passed = [connection];
    let mut space = [MaybeUninit::uninit(); ONE_DESCRIPTOR];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    ancillary.push(SendAncillaryMessage::ScmRights(&passed));
    let number = number.to_be_bytes();
    let written = sendmsg(socket, &[IoSlice::new(&number)], &mut ancillary, SendFlags::empty())?;
    if written < RECORD {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

pub fn is_full(why: &io::Error) -> bool {
    why.kind() == io::ErrorKind::WouldBlock || Errno::from_io_error(why) == Some(Errno::TOOMANYREFS)
}

pub async fn receive(socket: &UnixStream) -> io::Result<Option<Record>> {
    let mut number = [0; RECORD];
    let mut read = 0;
    let mut connection = None;
    while read < RECORD {
        let rest = &mut number[read..];
        let part = socket.async_io(Interest::READABLE, || receive_part(socket.as_fd(), rest));
        let part = part.await?;
        if part.read == 0 && read == 0 {
            return Ok(None);
        }
        if part.read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        read += part.read;
        connection = connection.or(part.connection);
    }
    let missing = || io::Error::new(io::ErrorKind::InvalidData, "a record with no descriptor");
    let connection = connection.ok_or_else(missing)?;
    Ok(Some(Record { number: u64::from_be_bytes(number), connection }))
}

struct Part {
    read: usize,
    connection: Option<OwnedFd>,
}

fn receive_part(socket: BorrowedFd<'_>, into: &mut [u8]) -> io::Result<Part> {
    let mut space = [MaybeUninit::uninit(); ONE_DESCRIPTOR];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let received = recvmsg(socket, &mut [IoSliceMut::new(into)], &mut ancillary, CLOSED_ON_EXEC)?;
    let mut passed = ancillary.drain().filter_map(|message| match message {
        RecvAncillaryMessage::ScmRights(descriptors) => Some(descriptors),
        _ => None,
    });
    let connection = passed.next().and_then(|mut descriptors| descriptors.next());
    if let Some(connection) = &connection {
        rustix::io::fcntl_setfd(connection, FdFlags::CLOEXEC)?;
    }
    Ok(Part { read: received.bytes, connection })
}

pub fn stream(connection: OwnedFd) -> io::Result<UnixStream> {
    rustix::net::sockopt::socket_type(&connection)?;
    let connection = std::os::unix::net::UnixStream::from(connection);
    connection.set_nonblocking(true)?;
    UnixStream::from_std(connection)
}

pub struct Tie<T>(Arc<Mutex<Option<T>>>);

impl<T> Tie<T> {
    pub fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl<T> Clone for Tie<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

pub struct Tied<T> {
    stream: UnixStream,
    tie: Tie<T>,
}

impl<T> Tied<T> {
    pub fn new(stream: UnixStream, tied: T) -> Self {
        Self { stream, tie: Tie(Arc::new(Mutex::new(Some(tied)))) }
    }
}

impl<T> Drop for Tied<T> {
    fn drop(&mut self) {
        drop(self.tie.take());
    }
}

impl<T: Send + 'static> Connected for Tied<T> {
    type ConnectInfo = Tie<T>;

    fn connect_info(&self) -> Tie<T> {
        self.tie.clone()
    }
}

impl<T> AsyncRead for Tied<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buf)
    }
}

impl<T> AsyncWrite for Tied<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests;
