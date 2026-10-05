// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_listen_address_is_a_socket_address_or_a_path() {
    assert_eq!(
        "127.0.0.1:50051".parse::<Listen>(),
        Ok(Listen::Tcp("127.0.0.1:50051".parse().unwrap()))
    );
    assert_eq!(
        "unix:/run/ether.sock".parse::<Listen>(),
        Ok(Listen::Unix("/run/ether.sock".into()))
    );
    assert_eq!(
        "/run/ether.sock".parse::<Listen>(),
        Ok(Listen::Unix("/run/ether.sock".into()))
    );
    assert_eq!(
        "ether.sock".parse::<Listen>(),
        Err("'ether.sock' is not host:port or a socket path (a path has a slash in it)".into())
    );
    assert_eq!(
        Listen::Unix("/run/ether.sock".into()).to_string(),
        "unix:/run/ether.sock"
    );
}
#[tokio::test]
async fn binding_port_zero_answers_with_the_port_the_kernel_gave() {
    let bound = bind(&Listen::Tcp("127.0.0.1:0".parse().unwrap()))
        .await
        .expect("a free port binds");
    let Listen::Tcp(at) = bound.at().expect("a bound listener knows where it is") else {
        panic!("a TCP listen binds a TCP address");
    };
    assert_ne!(at.port(), 0, "port 0 is the request, not the answer");
    assert!(
        std::net::TcpStream::connect(at).is_ok(),
        "what it answered is what it is listening on"
    );
}

#[tokio::test]
async fn a_connection_accepted_over_tcp_has_nagle_off() {
    let bound = bind(&Listen::Tcp("127.0.0.1:0".parse().unwrap()))
        .await
        .expect("a free port binds");
    let Listen::Tcp(at) = bound.at().unwrap() else {
        panic!("a TCP listen binds a TCP address");
    };
    let mut incoming = bound.incoming();
    let _first = tokio::net::TcpStream::connect(at).await.unwrap();
    let _second = tokio::net::TcpStream::connect(at).await.unwrap();
    let Some(Ok(Socket {
        connection,
        io: Io::Tcp(accepted),
    })) = incoming.next().await
    else {
        panic!("the connection arrives as a TCP socket");
    };
    assert!(
        accepted.nodelay().unwrap(),
        "a frame or a session's data is small, and latency is its cost"
    );
    assert_eq!(connection, Connection(1), "numbered as accepted");
    let Some(Ok(second)) = incoming.next().await else {
        panic!("the second connection arrives");
    };
    assert_eq!(second.connection, Connection(2));
}

#[tokio::test]
async fn a_bound_socket_is_at_the_path_it_was_given() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.sock");
    let bound = bind(&Listen::Unix(path.clone()))
        .await
        .expect("a socket binds");
    assert_eq!(bound.at().unwrap(), Listen::Unix(path));
}
