// SPDX-License-Identifier: ISC

use std::net::SocketAddr;

use terminal_api::v1;

use super::wire::{self, Backlog, Request};
use super::{Listen, Tls};
use crate::circuit::{Close, Reason, Received, Terminal};
use crate::config::services::Name;
use crate::transport::{Address, CircuitId, Protocol};
use crate::types::station;

fn at(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn telnet() -> Listen {
    Listen::Telnet {
        service: Name::parse("telnet").unwrap(),
        address: at("0.0.0.0:23"),
        tls: Some(Tls::Files { cert: "/etc/cert.pem".into(), key: "/etc/key.pem".into() }),
        srp: true,
    }
}

fn ssh() -> Listen {
    Listen::Ssh {
        service: Name::parse("ssh").unwrap(),
        address: at("[::1]:2222"),
        host_key: Some("/var/lib/ubbnode/ssh_host_key".into()),
    }
}

#[test]
fn a_socket_address_goes_as_its_ip_bytes_and_port() {
    assert_eq!(
        wire::socket_address(at("192.0.2.7:8010")),
        v1::SocketAddress { ip: vec![192, 0, 2, 7], port: 8010 }
    );
    let v6 = wire::socket_address(at("[2001:db8::1]:22"));
    assert_eq!(
        (v6.ip, v6.port),
        (vec![0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], 22)
    );
}

#[test]
fn a_socket_address_reads_back_as_it_went() {
    for text in ["192.0.2.7:8010", "[2001:db8::1]:22", "0.0.0.0:0"] {
        assert_eq!(wire::socket(&wire::socket_address(at(text))), Ok(at(text)));
    }
}

#[test]
fn an_address_of_the_wrong_length_or_port_is_malformed() {
    let short = wire::socket(&v1::SocketAddress { ip: vec![10, 0, 0], port: 23 }).unwrap_err();
    assert_eq!(short.to_string(), "ip: 3 bytes is not an IP address");
    let far = wire::socket(&v1::SocketAddress { ip: vec![10, 0, 0, 1], port: 65536 }).unwrap_err();
    assert_eq!(far.to_string(), "port: 65536 is not 0 to 65535");
}

#[test]
fn a_listen_reads_back_as_it_was_asked_for() {
    for listen in [telnet(), ssh()] {
        let request = wire::listen_request(&listen);
        assert_eq!(
            Request::try_from(&request),
            Ok(Request { listen, backlog: Backlog::default() })
        );
    }
}

#[test]
fn a_telnet_listen_names_its_certificate_files() {
    let request = wire::listen_request(&telnet());
    assert_eq!(
        request,
        v1::ListenRequest {
            protocol: Some(v1::listen_request::Protocol::Telnet(v1::TelnetListen {
                address: Some(v1::SocketAddress { ip: vec![0, 0, 0, 0], port: 23 }),
                tls: Some(v1::Tls {
                    certificate: Some(v1::tls::Certificate::Pem(v1::Pem {
                        cert: "/etc/cert.pem".to_owned(),
                        key: "/etc/key.pem".to_owned(),
                    })),
                }),
                srp: true,
            })),
            backlog: None,
            service: "telnet".to_owned(),
        }
    );
}

#[test]
fn a_backlog_is_one_to_1024_and_sixteen_unless_asked() {
    assert_eq!(Backlog::default().get(), 16);
    assert_eq!(Backlog::try_from(1024).map(Backlog::get), Ok(1024));
    assert_eq!(Backlog::try_from(0).unwrap_err().to_string(), "backlog: 0 is not 1 to 1024");
    assert_eq!(Backlog::try_from(1025).unwrap_err().to_string(), "backlog: 1025 is not 1 to 1024");
}

#[test]
fn a_listen_with_no_protocol_or_service_is_malformed() {
    let mut request = wire::listen_request(&ssh());
    request.service = String::new();
    assert_eq!(Request::try_from(&request).unwrap_err().field(), "service");
    let request = v1::ListenRequest { protocol: None, backlog: None, service: "ssh".to_owned() };
    assert_eq!(Request::try_from(&request).unwrap_err().to_string(), "protocol: unset");
}

fn offered(protocol: v1::offered::Protocol) -> v1::Offered {
    v1::Offered {
        session: Some(v1::Session { descriptor: vec![1] }),
        number: 7,
        remote: Some(wire::socket_address(at("192.0.2.9:40000"))),
        local: Some(wire::socket_address(at("127.0.0.1:8010"))),
        user: "N7LEM".to_owned(),
        protocol: Some(protocol),
    }
}

#[test]
fn a_telnet_caller_is_offered_to_the_router_as_a_terminal_circuit() {
    let telnet = offered(v1::offered::Protocol::Telnet(v1::TelnetCaller {
        authenticated: true,
        local_echo: true,
    }));
    let info = wire::info(&telnet, &Name::parse("telnet").unwrap()).unwrap();
    assert_eq!(
        (
            info.remote,
            info.local,
            info.user,
            info.authenticated,
            info.local_echo,
            info.protocol,
            info.port,
            info.circuit,
            info.service
        ),
        (
            Address::Socket(at("192.0.2.9:40000")),
            Address::Socket(at("127.0.0.1:8010")),
            Some(station::Id::parse("N7LEM").unwrap()),
            true,
            true,
            Protocol::Telnet,
            None,
            CircuitId(7),
            Some(Name::parse("telnet").unwrap())
        )
    );
}

#[test]
fn an_ssh_shell_and_an_sftp_subsystem_are_authenticated_circuits_of_their_own() {
    let ssh_name = Name::parse("ssh").unwrap();
    let channel = |channel: v1::ssh_caller::Channel| {
        let ssh = offered(v1::offered::Protocol::Ssh(v1::SshCaller { channel: channel as i32 }));
        let info = wire::info(&ssh, &ssh_name).unwrap();
        (info.protocol, info.authenticated, info.local_echo)
    };
    assert_eq!(channel(v1::ssh_caller::Channel::Shell), (Protocol::Ssh, true, false));
    assert_eq!(channel(v1::ssh_caller::Channel::Sftp), (Protocol::Sftp, true, false));
    let unnamed = offered(v1::offered::Protocol::Ssh(v1::SshCaller { channel: 0 }));
    assert_eq!(
        wire::info(&unnamed, &ssh_name).unwrap_err().to_string(),
        "ssh.channel: 0 is not a channel"
    );
}

#[test]
fn an_offer_logged_in_as_no_callsign_is_malformed() {
    let mut telnet = offered(v1::offered::Protocol::Telnet(v1::TelnetCaller::default()));
    telnet.user = "N7LEM-1".to_owned();
    assert_eq!(wire::info(&telnet, &Name::parse("telnet").unwrap()).unwrap_err().field(), "user");
}

fn event(event: v1::session_event::Event) -> Option<Result<v1::SessionEvent, tonic::Status>> {
    Some(Ok(v1::SessionEvent { event: Some(event) }))
}

fn closed(reason: v1::closed::Reason) -> Option<Received> {
    wire::received(event(v1::session_event::Event::Closed(v1::Closed { reason: reason as i32 })))
}

#[test]
fn what_stationd_says_on_a_session_is_read_as_a_circuit_reads_it() {
    use v1::session_event::Event;
    assert_eq!(
        wire::received(event(Event::Data(b"hi".to_vec()))),
        Some(Received::Data(bytes::Bytes::from_static(b"hi")))
    );
    assert_eq!(
        wire::received(event(Event::LocalEcho(true))),
        Some(Received::Terminal(Terminal::LocalEcho(true)))
    );
    assert_eq!(wire::received(Some(Ok(v1::SessionEvent { event: None }))), None);
}

#[test]
fn a_session_closes_as_the_caller_or_the_client_ended_it() {
    assert_eq!(closed(v1::closed::Reason::HungUp), Some(Received::Closed(Close::normal())));
    assert_eq!(closed(v1::closed::Reason::Disconnected), Some(Received::Closed(Close::normal())));
    assert_eq!(
        closed(v1::closed::Reason::Broken),
        Some(Received::Closed(Close { reason: Reason::LinkFailure, detail: String::new() }))
    );
}

#[test]
fn a_session_that_ends_without_a_close_is_stationd_failing() {
    assert_eq!(
        wire::received(None),
        Some(Received::Closed(Close {
            reason: Reason::DaemonFailure,
            detail: "the session ended without a close".to_owned(),
        }))
    );
    assert_eq!(
        closed(v1::closed::Reason::Unspecified),
        Some(Received::Closed(Close {
            reason: Reason::DaemonFailure,
            detail: "stationd named close reason 0, which is not one".to_owned(),
        }))
    );
}

use crate::config::services::{
    Address as ServiceAddress, Bindings, Program, ServicesConfig, SpawnServiceConfig, TcpBinding,
    Tls as BindingTls, TlsConfig,
};

fn binding(addr: &str, tls: Option<(&str, &str)>) -> TcpBinding {
    TcpBinding {
        addr: addr.parse().unwrap(),
        tls: tls
            .map(|(cert, key)| BindingTls::Own(TlsConfig { cert: cert.into(), key: key.into() })),
    }
}

fn spawned_wx() -> SpawnServiceConfig {
    SpawnServiceConfig {
        name: Name::parse("WX").unwrap(),
        program: Program::parse("/usr/local/bin/wx").unwrap(),
        args: Vec::new(),
        address: vec![
            ServiceAddress::Ax25 {
                id: station::Id::parse("N7LEM-4").unwrap(),
                ports: crate::config::services::Ports::Every,
            },
            ServiceAddress::Tcp(binding("[::]:8023", None)),
        ],
    }
}

fn station_config() -> crate::config::Config {
    use crate::config::{SshConfig, TelnetConfig};
    let id = station::Id::parse("N7LEM").unwrap();
    let mut config = crate::config::Config::new(crate::config::StationConfig::new(id));
    config.services = Some(ServicesConfig {
        bbs: Some(crate::config::MailConfig { srp: true, ..Default::default() }),
        telnet: Some(TelnetConfig {
            tcp: Bindings::new(vec![
                binding("127.0.0.1:8010", None),
                binding("[::]:8443", Some(("/etc/stationd/cert.pem", "/etc/stationd/key.pem"))),
            ])
            .unwrap(),
            transmit: crate::config::Transmit::default(),
        }),
        ssh: Some(SshConfig {
            tcp: Bindings::new(vec![binding("127.0.0.1:8022", None)]).unwrap(),
            host_key: Some("/etc/stationd/ssh_host_key".into()),
            transmit: crate::config::Transmit::default(),
        }),
        spawn: vec![spawned_wx()],
        ..ServicesConfig::default()
    });
    config
}

fn telnet_on(service: &str, address: &str, tls: Option<Tls>, srp: bool) -> Listen {
    Listen::Telnet { service: Name::parse(service).unwrap(), address: at(address), tls, srp }
}

#[test]
fn ubbnode_listens_on_stationd_for_its_telnet_and_ssh_bindings_and_its_spawn_ports() {
    let files =
        Tls::Files { cert: "/etc/stationd/cert.pem".into(), key: "/etc/stationd/key.pem".into() };
    assert_eq!(
        super::listens(&station_config()),
        vec![
            telnet_on("telnet", "127.0.0.1:8010", None, true),
            telnet_on("telnet", "[::]:8443", Some(files), true),
            telnet_on("WX", "[::]:8023", None, true),
            Listen::Ssh {
                service: Name::parse("ssh").unwrap(),
                address: at("127.0.0.1:8022"),
                host_key: Some("/etc/stationd/ssh_host_key".into()),
            },
        ]
    );
}

#[test]
fn a_binding_without_a_tls_block_of_its_own_is_plain_whatever_the_stations_certificate() {
    let mut config = station_config();
    config.tls = Some(crate::config::Tls::SelfSigned);
    config.services.as_mut().unwrap().bbs.as_mut().unwrap().srp = false;
    assert_eq!(super::listens(&config)[0], telnet_on("telnet", "127.0.0.1:8010", None, false));
}

#[test]
fn an_empty_tls_block_presents_the_stations_certificate_and_auto_cert_is_self_signed() {
    let mut config = station_config();
    config.tls = Some(crate::config::Tls::SelfSigned);
    config.services.as_mut().unwrap().spawn[0].address[1] = ServiceAddress::Tcp(TcpBinding {
        addr: "[::]:8023".parse().unwrap(),
        tls: Some(BindingTls::Station),
    });
    assert_eq!(
        super::listens(&config)[2],
        telnet_on("WX", "[::]:8023", Some(Tls::SelfSigned), true)
    );
}
