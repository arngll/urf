// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio_util::sync::CancellationToken;

use urf::circuit::{self, Circuit, Received};

const CHUNK: usize = 4096;

pub(super) fn pty(signals: bool) -> io::Result<(OwnedFd, OwnedFd)> {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    if !signals {
        let mut termios = rustix::termios::tcgetattr(&slave)?;
        termios.local_modes.remove(rustix::termios::LocalModes::ISIG);
        rustix::termios::tcsetattr(&slave, rustix::termios::OptionalActions::Now, &termios)?;
    }
    Ok((master, slave))
}

pub(super) struct Master(AsyncFd<OwnedFd>);

impl Master {
    pub(super) fn new(fd: OwnedFd) -> io::Result<Self> {
        let flags = rustix::fs::fcntl_getfl(&fd)?;
        rustix::fs::fcntl_setfl(&fd, flags | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Self(AsyncFd::new(fd)?))
    }
}

impl AsyncRead for Master {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut guard = ready!(self.0.poll_read_ready(cx))?;
            let unfilled = buf.initialize_unfilled();
            match guard.try_io(|fd| Ok(rustix::io::read(fd.get_ref(), &mut *unfilled)?)) {
                Ok(Ok(n)) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(e)) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(e)) => return Poll::Ready(Err(e)),
                Err(_) => {}
            }
        }
    }
}

impl AsyncWrite for Master {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut guard = ready!(self.0.poll_write_ready(cx))?;
            if let Ok(written) = guard.try_io(|fd| Ok(rustix::io::write(fd.get_ref(), buf)?)) {
                return Poll::Ready(written);
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

pub(super) fn start<IO>(
    circuit: Circuit,
    io: IO,
) -> (CancellationToken, tokio::task::JoinHandle<()>)
where
    IO: AsyncRead + AsyncWrite + Send + 'static,
{
    let (from_child, to_child) = tokio::io::split(io);
    let (sender, reader) = circuit.split();
    let hung_up = CancellationToken::new();
    tokio::spawn(heard(reader, to_child, hung_up.clone()));
    let done = tokio::spawn(said(from_child, sender));
    (hung_up, done)
}

async fn heard(
    mut reader: Box<dyn circuit::Reader>,
    mut to_child: impl AsyncWrite + Unpin,
    hung_up: CancellationToken,
) {
    loop {
        match reader.recv().await {
            Ok(Received::Data(data)) => {
                if to_child.write_all(&data).await.is_err() {
                    break;
                }
            }
            Ok(Received::Terminal(_) | Received::Reset(_) | Received::Lost(_)) => {}
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
    let _ = to_child.shutdown().await;
    hung_up.cancel();
}

async fn said(mut from_child: impl AsyncRead + Unpin, sender: circuit::Sender) {
    let mut chunk = vec![0; CHUNK];
    while let Ok(n @ 1..) = from_child.read(&mut chunk).await {
        if sender.send(Bytes::copy_from_slice(&chunk[..n])).await.is_err() {
            break;
        }
    }
    sender.disconnect();
}
