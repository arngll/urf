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
    sockopt::set_tcp_keepidle(&connection, limits.probe_after)?;
    sockopt::set_tcp_keepintvl(&connection, limits.probe_every)?;
    end_if_unread(connection, limits.most_unread)
}

pub fn end_if_unread(socket: impl AsFd, most_unread: Duration) -> io::Result<()> {
    let millis = u32::try_from(most_unread.as_millis()).map_err(io::Error::other)?;
    Ok(sockopt::set_tcp_user_timeout(socket, millis)?)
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
        assert_eq!(sockopt::tcp_keepidle(&connection).unwrap(), Duration::from_secs(40));
        assert_eq!(sockopt::tcp_keepintvl(&connection).unwrap(), Duration::from_secs(7));
        assert_eq!(sockopt::tcp_user_timeout(&connection).unwrap(), 100_000);
    }

    #[test]
    fn a_connection_that_is_ended_only_when_unread_is_not_probed() {
        let (_listener, connection) = connected();
        end_if_unread(&connection, Duration::from_secs(100)).unwrap();
        assert!(!sockopt::socket_keepalive(&connection).unwrap());
        assert_eq!(sockopt::tcp_user_timeout(&connection).unwrap(), 100_000);
    }
}
