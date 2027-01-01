// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::AsFd;
use std::time::Duration;

use rustix::net::sockopt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub probe_after: Duration,
    pub probe_every: Duration,
    pub most_unread: Duration,
}

pub fn end_if_gone_or_unread(connection: impl AsFd, limits: Limits) -> io::Result<()> {
    sockopt::set_socket_keepalive(&connection, true)?;
    #[cfg(not(target_os = "openbsd"))]
    {
        sockopt::set_tcp_keepidle(&connection, limits.probe_after)?;
        sockopt::set_tcp_keepintvl(&connection, limits.probe_every)?;
    }
    end_if_unread(connection, limits.most_unread)
}

pub fn end_if_unread(socket: impl AsFd, most_unread: Duration) -> io::Result<()> {
    progress::limit(socket.as_fd(), most_unread)
}

#[cfg(target_os = "linux")]
mod progress {
    use std::io;
    use std::os::fd::BorrowedFd;
    use std::time::Duration;

    use rustix::net::sockopt;

    pub(super) fn limit(socket: BorrowedFd<'_>, most_unread: Duration) -> io::Result<()> {
        let millis = u32::try_from(most_unread.as_millis()).map_err(io::Error::other)?;
        Ok(sockopt::set_tcp_user_timeout(socket, millis)?)
    }

    #[cfg(test)]
    pub(super) fn limit_of(socket: BorrowedFd<'_>) -> Duration {
        Duration::from_millis(sockopt::tcp_user_timeout(socket).unwrap().into())
    }
}

#[cfg(target_os = "freebsd")]
mod progress {
    use std::io;
    use std::os::fd::{AsRawFd, BorrowedFd};
    use std::time::Duration;

    pub(super) fn limit(socket: BorrowedFd<'_>, most_unread: Duration) -> io::Result<()> {
        let seconds = most_unread.as_millis().div_ceil(1000);
        let seconds = libc::c_uint::try_from(seconds).map_err(io::Error::other)?;
        // SAFETY: `TCP_MAXUNACKTIME` takes a pointer to an unsigned int and its
        // size, which is what we give it, and the kernel only reads it.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_MAXUNACKTIME,
                std::ptr::from_ref(&seconds).cast(),
                size_of_val(&seconds) as libc::socklen_t,
            )
        };
        match set {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    #[cfg(test)]
    pub(super) fn limit_of(socket: BorrowedFd<'_>) -> Duration {
        let mut seconds: libc::c_uint = 0;
        let mut length = size_of_val(&seconds) as libc::socklen_t;
        // SAFETY: `TCP_MAXUNACKTIME` gives an unsigned int. `seconds` is one,
        // and `length` says how large it is.
        let read = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_MAXUNACKTIME,
                std::ptr::from_mut(&mut seconds).cast(),
                &mut length,
            )
        };
        assert_eq!(read, 0, "{}", io::Error::last_os_error());
        Duration::from_secs(seconds.into())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod progress {
    use std::io;
    use std::os::fd::BorrowedFd;
    use std::time::Duration;

    #[expect(clippy::unnecessary_wraps, reason = "the other systems can fail")]
    pub(super) fn limit(_socket: BorrowedFd<'_>, _most_unread: Duration) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use super::*;

    fn connected() -> (TcpListener, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let connection = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (listener, connection)
    }

    #[test]
    fn a_connection_is_probed_and_ended_after_the_times_it_is_given() {
        let (_listener, connection) = connected();
        let limits = Limits {
            probe_after: Duration::from_secs(40),
            probe_every: Duration::from_secs(7),
            most_unread: Duration::from_secs(100),
        };
        end_if_gone_or_unread(&connection, limits).unwrap();
        assert!(sockopt::socket_keepalive(&connection).unwrap());
        #[cfg(not(target_os = "openbsd"))]
        {
            assert_eq!(sockopt::tcp_keepidle(&connection).unwrap(), Duration::from_secs(40));
            assert_eq!(sockopt::tcp_keepintvl(&connection).unwrap(), Duration::from_secs(7));
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        assert_eq!(progress::limit_of(connection.as_fd()), Duration::from_secs(100));
    }

    #[test]
    fn a_connection_that_is_ended_only_when_unread_is_not_probed() {
        let (_listener, connection) = connected();
        end_if_unread(&connection, Duration::from_secs(100)).unwrap();
        assert!(!sockopt::socket_keepalive(&connection).unwrap());
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        assert_eq!(progress::limit_of(connection.as_fd()), Duration::from_secs(100));
    }
}
