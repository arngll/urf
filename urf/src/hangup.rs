// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{AsFd, OwnedFd};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

pub struct Watch(AsyncFd<OwnedFd>);

impl Watch {
    pub fn of(socket: impl AsFd) -> io::Result<Self> {
        let watched = socket.as_fd().try_clone_to_owned()?;
        // SAFETY: `watched` is an open `OwnedFd` that we give to the `AsyncFd`,
        // so it stays open as long as the `AsyncFd` does and always names the
        // same socket.
        let watched = unsafe { AsyncFd::register_with_interest(watched, Interest::READABLE) }?;
        Ok(Self(watched))
    }

    pub async fn hung_up(&self) {
        while let Ok(mut ready) = self.0.readable().await {
            if ready.ready().is_read_closed() {
                return;
            }
            ready.clear_ready();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    async fn connected() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let caller = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (station, _) = listener.accept().await.unwrap();
        (caller, station)
    }

    async fn sees_a_hangup(watch: &Watch) -> bool {
        tokio::time::timeout(Duration::from_secs(10), watch.hung_up()).await.is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn a_hangup_is_seen_behind_unread_typing_and_the_typing_can_still_be_read() {
        let (mut caller, mut station) = connected().await;
        let watch = Watch::of(&station).unwrap();
        assert!(!sees_a_hangup(&watch).await);
        caller.write_all(b"typed ").await.unwrap();
        assert!(!sees_a_hangup(&watch).await);
        caller.write_all(b"ahead").await.unwrap();
        assert!(!sees_a_hangup(&watch).await);
        tokio::time::resume();
        drop(caller);
        assert!(sees_a_hangup(&watch).await);
        let mut typed = String::new();
        station.read_to_string(&mut typed).await.unwrap();
        assert_eq!(typed, "typed ahead");
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_is_reset_behind_unread_typing_has_been_hung_up() {
        let (mut caller, mut station) = connected().await;
        let watch = Watch::of(&station).unwrap();
        caller.write_all(b"typed ahead").await.unwrap();
        station.write_all(b"unread").await.unwrap();
        assert!(!sees_a_hangup(&watch).await);
        tokio::time::resume();
        drop(caller);
        assert!(sees_a_hangup(&watch).await);
    }
}
