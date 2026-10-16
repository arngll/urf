// SPDX-License-Identifier: ISC

//! Dialling a tonic service: `http://host:port`, or `unix:/path` for
//! a socket on this host.

use std::path::PathBuf;

use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Error, Uri};

fn packet(
    path: PathBuf,
) -> impl tower::Service<Uri, Response = TokioIo<UnixStream>, Error = std::io::Error, Future: Send>
+ Clone
+ Send
+ 'static {
    tower::service_fn(move |_: Uri| {
        let path = path.clone();
        async move { UnixStream::connect(path).await.map(TokioIo::new) }
    })
}

pub fn unix_endpoint() -> Endpoint {
    // The URI names nothing the packet uses; HTTP/2 wants an
    // authority all the same.
    Endpoint::from_static("http://unix.socket")
}

/// A channel over the Unix socket at `path`.
pub async fn unix(path: PathBuf) -> Result<Channel, Error> {
    unix_endpoint().connect_with_connector(packet(path)).await
}

pub fn unix_lazy(endpoint: Endpoint, path: PathBuf) -> Channel {
    endpoint.connect_with_connector_lazy(packet(path))
}

/// A channel to the service at `target`.
pub async fn dial(target: &str) -> Result<Channel, Error> {
    match target.strip_prefix("unix:") {
        Some(path) => unix(PathBuf::from(path)).await,
        None => Endpoint::from_shared(target.to_owned())?.connect().await,
    }
}

pub fn dial_lazy(target: &str) -> Result<Channel, Error> {
    Ok(match target.strip_prefix("unix:") {
        Some(path) => unix_lazy(unix_endpoint(), PathBuf::from(path)),
        None => Endpoint::from_shared(target.to_owned())?.connect_lazy(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Address, Malformed> {
        s.parse()
    }

    #[test]
    fn an_address_names_a_scheme_and_a_host() {
        let address = parse(" http://127.0.0.1:50052 ").unwrap();
        assert_eq!(address.to_string(), "http://127.0.0.1:50052");
        assert!(
            matches!(&address, Address::Tcp { authority, .. } if authority.port_u16() == Some(50052))
        );
        let Address::Tcp { scheme, authority } = &address else { panic!("{address:?}") };
        assert_eq!(Address::tcp_uri(scheme, authority).to_string(), "http://127.0.0.1:50052/");
        assert_eq!(parse("http://packetd:1/").unwrap().to_string(), "http://packetd:1");
        assert_eq!(parse("https://packetd:1").unwrap().to_string(), "https://packetd:1");
    }

    #[test]
    fn what_is_not_an_endpoint_is_refused_and_says_why() {
        assert_eq!(
            parse("not an endpoint").unwrap_err(),
            Malformed::Uri("invalid uri character".to_owned())
        );
        assert_eq!(parse("127.0.0.1:50052").unwrap_err(), Malformed::Incomplete);
        assert_eq!(parse("/sessions").unwrap_err(), Malformed::Incomplete);
        assert_eq!(parse("unix:").unwrap_err(), Malformed::Incomplete);
        assert_eq!(parse("").unwrap_err(), Malformed::Uri("empty string".to_owned()));
    }

    #[test]
    fn a_scheme_other_than_http_is_refused() {
        assert_eq!(parse("ftp://packetd:1").unwrap_err(), Malformed::Scheme("ftp".to_owned()));
        assert_eq!(
            Malformed::Scheme("ftp".to_owned()).to_string(),
            "ftp: expected http://host:port or https://host:port"
        );
    }

    #[test]
    fn an_address_may_be_a_socket_path() {
        let address = parse("unix:/run/packetd/sessions.sock").unwrap();
        assert_eq!(address, Address::Unix("/run/packetd/sessions.sock".into()));
        assert_eq!(address.to_string(), "unix:/run/packetd/sessions.sock");
    }

    #[test]
    fn a_socket_address_is_dialed_over_http() {
        let v4: std::net::SocketAddr = "127.0.0.1:60053".parse().unwrap();
        assert_eq!(Address::from(v4).to_string(), "http://127.0.0.1:60053");
        let v6: std::net::SocketAddr = "[::1]:60053".parse().unwrap();
        assert_eq!(Address::from(v6).to_string(), "http://[::1]:60053");
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn address() -> impl Strategy<Value = Address> {
            let host = prop_oneof![
                any::<std::net::Ipv4Addr>().prop_map(|ip| ip.to_string()),
                any::<std::net::Ipv6Addr>().prop_map(|ip| format!("[{ip}]")),
                "[a-z][a-z0-9-]{0,10}(\\.[a-z][a-z0-9-]{0,10}){0,2}",
            ];
            prop_oneof![
                (prop_oneof![Just("http"), Just("https")], host, any::<u16>()).prop_map(
                    |(scheme, host, port)| parse(&format!("{scheme}://{host}:{port}")).unwrap()
                ),
                "[^\\s]+".prop_map(|path| Address::Unix(path.into())),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn an_address_parses_back(address in address()) {
                prop_assert_eq!(parse(&address.to_string()), Ok(address));
            }

            #[test]
            fn any_text_is_an_address_or_is_refused(text in any::<String>()) {
                if let Ok(address) = parse(&text) {
                    prop_assert_eq!(parse(&address.to_string()), Ok(address));
                }
            }
        }
    }
}
