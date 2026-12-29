// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, Interest, ReadBuf};

const AT_ONCE: Timespec = Timespec { tv_sec: 0, tv_nsec: 0 };

pub struct Typed {
    socket: AsyncFd<OwnedFd>,
    urgent: Arc<AtomicBool>,
}

impl Typed {
    pub fn on(socket: impl AsFd) -> io::Result<Self> {
        let socket = socket.as_fd().try_clone_to_owned()?;
        // SAFETY: `socket` is an open `OwnedFd` that we give to the `AsyncFd`,
        // so it stays open as long as the `AsyncFd` does and always names the
        // same socket.
        let socket = unsafe { AsyncFd::register_with_interest(socket, Interest::READABLE) }?;
        Ok(Self { socket, urgent: Arc::default() })
    }

    pub(crate) fn urgent(&self) -> Arc<AtomicBool> {
        self.urgent.clone()
    }
}

fn urgent_data_waits(socket: &OwnedFd) -> io::Result<bool> {
    let mut asked = [PollFd::new(socket, PollFlags::PRI)];
    poll(&mut asked, Some(&AT_ONCE))?;
    Ok(asked[0].revents().contains(PollFlags::PRI))
}

impl AsyncRead for Typed {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut ready = ready!(self.socket.poll_read_ready(context))?;
            let read = ready.try_io(|socket| {
                let length = rustix::io::read(socket, buf.initialize_unfilled())?;
                Ok((length, urgent_data_waits(socket.get_ref())?))
            });
            if let Ok(read) = read {
                let (length, urgent) = read?;
                buf.advance(length);
                self.urgent.store(urgent, Ordering::Relaxed);
                return Poll::Ready(Ok(()));
            }
        }
    }
}
