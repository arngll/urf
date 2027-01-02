// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::PathBuf;
use std::time::Duration;

use proptest::collection::{btree_set, vec};
use proptest::option;
use proptest::prelude::*;
use strum::IntoEnumIterator;

use crate::lsockemud::Addressing;
use crate::lsockemud::tests::configurations;
use crate::programs::{CommandLine, Helpers, Programs};
use crate::services::{self, Address, Bindings, GatewayCall, ServicesConfig, TcpBinding};
use crate::testing;
use crate::{
    self as cfg, AtCall, FilterResult, ForwardRemoteConfig, ForwardVia, Forwarding, MailConfig,
    Security, TimeBand, Transmit, listener, ttylink,
};
use urf::ax25::wire::Path;
use urf::circuit::IdleLimit;
use urf::netrom::routing::Quality;
use urf::netrom::wire::{Inp3Settings, NegativeLimit};
use urf::packet::identity;
use urf::packet::link::{Framing, Mode, Modulation};
use urf::packet::wire::Bounded;
use urf::port::Ports;
use urf::rose::MaxCalls;
use urf::rose::testing::max_calls;
use urf::station;
use urf::station::wire::{NeighborOptions, PortIdentity};
use urf::{ax25, flexnet, netrom, port, rose};
use urf_mail::charset::Charset;
use urf_mail::message;
use urf_mail::{abtp, ha};

const SPAN_SECONDS: u64 = 631_107_417_600;

fn alias() -> impl Strategy<Value = netrom::Alias> {
    "[A-Z0-9]{1,6}".prop_map(|alias| netrom::Alias::parse(&alias).unwrap())
}

fn text() -> impl Strategy<Value = String> {
    "(?s).{0,12}"
}

fn path() -> impl Strategy<Value = PathBuf> {
    text().prop_map(PathBuf::from)
}

fn helpers() -> impl Strategy<Value = Helpers> {
    text().prop_map(|text| Helpers::parse(&format!("/{text}")).unwrap())
}

fn port_name() -> impl Strategy<Value = port::Name> {
    "[A-Za-z0-9_-]{1,32}".prop_map(|text| text.parse::<port::Name>().unwrap())
}

fn socket() -> impl Strategy<Value = SocketAddr> {
    let ip = prop_oneof![
        any::<std::net::Ipv4Addr>().prop_map(std::net::IpAddr::from),
        any::<std::net::Ipv6Addr>().prop_map(std::net::IpAddr::from),
    ];
    (ip, any::<u16>()).prop_map(|(ip, port)| SocketAddr::new(ip, port))
}

fn binding() -> impl Strategy<Value = TcpBinding> {
    let tls = prop_oneof![
        Just(services::Tls::Station),
        (path(), path())
            .prop_map(|(cert, key)| services::Tls::Own(services::TlsConfig { cert, key })),
    ];
    (socket(), option::of(tls)).prop_map(|(addr, tls)| TcpBinding { addr, tls })
}

fn bindings() -> impl Strategy<Value = Bindings> {
    vec(binding(), 1..2).prop_map(|list| Bindings::new(list).unwrap())
}

fn ports() -> impl Strategy<Value = Ports> {
    prop_oneof![Just(Ports::Every), vec(port_name(), 1..3).prop_map(Ports::Only)]
}

fn ax25_address() -> impl Strategy<Value = Address> {
    (any::<station::Id>(), ports()).prop_map(|(id, ports)| Address::Ax25 { id, ports })
}

fn node_service() -> impl Strategy<Value = services::NodeService> {
    let ax25 =
        (any::<station::Id>(), ports()).prop_map(|(id, ports)| services::Ax25Address { id, ports });
    (vec(ax25, 0..2), option::of(alias()), vec(binding(), 0..2))
        .prop_map(|(ax25, alias, tcp)| services::NodeService { ax25, alias, tcp })
}

fn radio_address() -> impl Strategy<Value = Address> {
    prop_oneof![
        ax25_address(),
        (alias(), 1u8..=255).prop_map(|(alias, quality)| Address::Netrom {
            alias,
            quality: netrom::routing::Quality::new(quality).unwrap(),
        }),
    ]
}

fn address() -> impl Strategy<Value = Address> {
    prop_oneof![binding().prop_map(Address::Tcp), radio_address()]
}

fn addresses() -> impl Strategy<Value = Vec<Address>> {
    vec(address(), 0..2)
}

fn socket_path() -> impl Strategy<Value = urf::dial::SocketPath> {
    "(?s).{1,12}".prop_map(|path| urf::dial::SocketPath::new(path).unwrap())
}

fn daemon_address() -> impl Strategy<Value = urf::dial::Address> {
    let host = prop_oneof![
        any::<std::net::Ipv4Addr>().prop_map(|ip| ip.to_string()),
        "[a-z][a-z0-9-]{0,10}(\\.[a-z][a-z0-9-]{0,10}){0,2}",
    ];
    prop_oneof![
        (prop_oneof![Just("http"), Just("https")], host, any::<u16>()).prop_map(
            |(scheme, host, port)| format!("{scheme}://{host}:{port}")
                .parse::<urf::dial::Address>()
                .unwrap()
        ),
        "(?s).{1,12}".prop_map(|text| urf::dial::Address::Unix(PathBuf::from(text))),
    ]
}

fn whole_seconds() -> impl Strategy<Value = Duration> {
    any::<u64>().prop_map(Duration::from_secs)
}

fn spanned() -> impl Strategy<Value = Duration> {
    (0..SPAN_SECONDS, 0u32..1_000_000_000).prop_map(|(secs, nanos)| Duration::new(secs, nanos))
}

fn duration() -> impl Strategy<Value = Duration> {
    prop_oneof![whole_seconds(), spanned()]
}

fn nonzero(d: impl Strategy<Value = Duration>) -> impl Strategy<Value = Duration> {
    d.prop_filter("a nonzero duration", |d| !d.is_zero())
}

fn any_duration() -> impl Strategy<Value = Duration> {
    (any::<u64>(), 0u32..1_000_000_000).prop_map(|(secs, nanos)| Duration::new(secs, nanos))
}

fn route(continents: ha::Continents) -> impl Strategy<Value = ha::Address> {
    vec("[A-Za-z0-9]{1,6}", 1..5)
        .prop_map(move |areas| ha::Address::of_route(areas.join("."), continents).unwrap())
}

fn params() -> impl Strategy<Value = argon2::Params> {
    (1u32..=16, 1u32..=16)
        .prop_flat_map(|(p, t)| (8 * p..=u32::MAX, Just(t), Just(p)))
        .prop_map(|(m, t, p)| argon2::Params::new(m, t, p, None).unwrap())
}

fn position() -> impl Strategy<Value = cfg::Position> {
    let number = any::<f64>().prop_filter("a number", |f| !f.is_nan());
    (number.clone(), number).prop_map(|(lat, lon)| cfg::Position::new(lat, lon))
}

fn idle_limit() -> impl Strategy<Value = IdleLimit> {
    prop_oneof![Just(IdleLimit::Never), nonzero(duration()).prop_map(IdleLimit::After)]
}

fn station_stanza() -> BoxedStrategy<cfg::StationConfig> {
    (
        any::<station::Id>(),
        option::of(text().prop_filter("a text", |t| !t.is_empty())),
        text(),
        text(),
        option::of(position()),
        params(),
        duration(),
        idle_limit(),
    )
        .prop_map(
            |(id, ctext, info, locator, position, password_hash, shutdown_grace, idle_limit)| {
                cfg::StationConfig {
                    id,
                    ctext,
                    info,
                    locator,
                    position,
                    password_hash,
                    shutdown_grace,
                    idle_limit,
                }
            },
        )
        .boxed()
}

fn transmit() -> impl Strategy<Value = Transmit> {
    prop_oneof![Just(Transmit::Anyone), Just(Transmit::Local), Just(Transmit::Proved)]
}

fn security() -> impl Strategy<Value = Security> {
    prop_oneof![Just(Security::None), Just(Security::StartTls), Just(Security::Tls)]
}

fn time_band() -> impl Strategy<Value = TimeBand> {
    (0u8..24, 0u8..60, 0u8..24, 0u8..60).prop_map(|(sh, sm, eh, em)| {
        TimeBand::hhmm(&format!("{sh:02}{sm:02}"), &format!("{eh:02}{em:02}")).unwrap()
    })
}

fn at_call() -> impl Strategy<Value = AtCall> {
    prop_oneof![
        "[^*\\s\\pC]+".prop_map(|text| AtCall::Named(message::At::new(&text).unwrap())),
        "[^*]*".prop_map(|start| AtCall::Prefix(start.to_ascii_uppercase())),
    ]
}

fn forward_via() -> impl Strategy<Value = ForwardVia> {
    prop_oneof![
        Just(ForwardVia::Netrom),
        (port_name(), vec(any::<station::Id>(), 0..2))
            .prop_map(|(port, via)| ForwardVia::Ax25 { port, via }),
    ]
}

fn abtp_partner() -> impl Strategy<Value = cfg::AbtpPartner> {
    ("(?s).{1,12}", option::of(any::<station::Id>())).prop_map(|(password, id)| cfg::AbtpPartner {
        password: abtp::Password::new(&password).unwrap(),
        id,
    })
}

fn texts() -> impl Strategy<Value = Vec<String>> {
    vec(text(), 0..2)
}

type ForwardCalls = (
    station::Id,
    ForwardVia,
    Option<cfg::AbtpPartner>,
    bool,
    Vec<message::Recipient>,
    Vec<AtCall>,
    Vec<String>,
    Vec<String>,
);

fn forward_calls() -> impl Strategy<Value = ForwardCalls> {
    (
        any::<station::Id>(),
        forward_via(),
        option::of(abtp_partner()),
        any::<bool>(),
        vec("[^\\s\\pC]{1,12}".prop_map(|to| message::Recipient::new(&to).unwrap()), 0..2),
        vec(at_call(), 0..2),
        texts(),
        texts(),
    )
}

fn reverse_forwarding() -> impl Strategy<Value = cfg::ReverseForwarding> {
    option::of(nonzero(duration())).prop_map(|interval| cfg::ReverseForwarding { interval })
}

type ForwardTiming = (
    Option<Duration>,
    Option<cfg::ReverseForwarding>,
    Duration,
    Vec<TimeBand>,
    Option<ha::Address>,
    Vec<String>,
);

fn forward_timing(continents: ha::Continents) -> impl Strategy<Value = ForwardTiming> {
    (
        option::of(nonzero(duration())),
        option::of(reverse_forwarding()),
        duration(),
        vec(time_band(), 0..2),
        option::of(route(continents)),
        texts(),
    )
}

fn forward_flags() -> impl Strategy<Value = (usize, Forwarding, bool, bool)> {
    let forwarding = prop_oneof![
        (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(allow_b1, allow_b2, allow_didadit)| Forwarding::Fbb {
                allow_b1,
                allow_b2,
                allow_didadit,
            }
        ),
        any::<bool>().prop_map(|ctrl_z| Forwarding::Mbl { ctrl_z }),
    ];
    (any::<usize>(), forwarding, any::<bool>(), any::<bool>())
}

fn forward_remote(continents: ha::Continents) -> BoxedStrategy<ForwardRemoteConfig> {
    (forward_calls(), forward_timing(continents), forward_flags())
        .prop_map(
            |(
                (id, via, abtp, enabled, to_calls, at_calls, ha_patterns, ha_patterns_personal),
                (fwd_interval, reverse, con_timeout, fwd_times, hierarchical_address, script),
                (max_fbb_block_size, forwarding, personal_only, send_new),
            )| ForwardRemoteConfig {
                id,
                via,
                abtp,
                enabled,
                to_calls,
                at_calls,
                ha_patterns,
                ha_patterns_personal,
                fwd_interval,
                reverse,
                max_fbb_block_size,
                forwarding,
                personal_only,
                send_new,
                con_timeout,
                hierarchical_address,
                fwd_times,
                connect_script: script,
            },
        )
        .boxed()
}

fn fbb_filter() -> BoxedStrategy<cfg::FbbFilterConfig> {
    let action = prop_oneof![
        Just(FilterResult::Accept),
        Just(FilterResult::Reject),
        Just(FilterResult::Hold)
    ];
    let msg_type = option::of(prop_oneof![
        Just(message::Type::Personal),
        Just(message::Type::Bulletin),
        Just(message::Type::Traffic),
    ]);
    let pattern = || option::of("(?s).{1,12}");
    (action, msg_type, pattern(), pattern(), pattern(), pattern(), option::of(1usize..))
        .prop_map(|(action, msg_type, from, at, to, bid, min_len)| cfg::FbbFilterConfig {
            action,
            msg_type,
            from,
            at,
            to,
            bid,
            min_len,
        })
        .boxed()
}

fn patterns() -> BoxedStrategy<cfg::MailPatterns> {
    (texts(), texts(), texts(), texts())
        .prop_map(|(from, to, at, bid)| cfg::MailPatterns { from, to, at, bid })
        .boxed()
}

fn filters() -> BoxedStrategy<cfg::MailFilterConfig> {
    (
        (patterns(), patterns(), texts()),
        (any::<bool>(), any::<bool>(), any::<bool>(), vec(fbb_filter(), 0..2)),
    )
        .prop_map(
            |(
                (reject, hold, bad_words),
                (filter_wp_bulls, dont_check_from_call, refuse_bulls, fbb_filters),
            )| cfg::MailFilterConfig {
                reject,
                hold,
                bad_words,
                filter_wp_bulls,
                dont_check_from_call,
                refuse_bulls,
                fbb_filters,
            },
        )
        .boxed()
}

fn lifetimes() -> BoxedStrategy<cfg::Lifetimes> {
    let overrides = || {
        vec(
            (text(), any::<u32>()).prop_map(|(call, days)| cfg::LifetimeOverride { call, days }),
            0..3,
        )
    };
    (any::<[u32; 5]>(), overrides(), overrides(), overrides())
        .prop_map(|([personal, bulletin, traffic, bid, max_age], from, to, at)| cfg::Lifetimes {
            personal,
            bulletin,
            traffic,
            bid,
            max_age,
            from,
            to,
            at,
        })
        .boxed()
}

fn port_range() -> impl Strategy<Value = cfg::PortRange> {
    any::<(NonZeroU16, NonZeroU16)>()
        .prop_map(|(a, b)| cfg::PortRange::new(a.min(b), a.max(b)).expect("in order"))
}

fn listeners() -> BoxedStrategy<cfg::Listeners> {
    (
        option::of(bindings()),
        option::of(bindings()),
        option::of(bindings()),
        option::of(bindings()),
        option::of((bindings(), port_range())),
    )
        .prop_map(|(smtp, pop3, nntp, imap, ftp)| cfg::Listeners {
            smtp: smtp.map(|tcp| cfg::SmtpConfig { tcp }),
            pop3: pop3.map(|tcp| cfg::Pop3Config { tcp }),
            nntp: nntp.map(|tcp| cfg::NntpConfig { tcp }),
            imap: imap.map(|tcp| cfg::ImapConfig { tcp }),
            ftp: ftp.map(|(tcp, passive_ports)| cfg::FtpConfig { tcp, passive_ports }),
        })
        .boxed()
}

fn wp_address() -> impl Strategy<Value = cfg::WpAddress> {
    ("[^@\\s\\pC]+", option::of("[^\\s\\pC]+")).prop_map(|(to, at)| cfg::WpAddress {
        to: message::Recipient::new(&to).unwrap(),
        at: at.map(|at| message::At::new(&at).unwrap()),
    })
}

fn maint() -> impl Strategy<Value = cfg::MaintConfig> {
    nonzero(any_duration()).prop_map(|interval| cfg::MaintConfig { interval })
}

fn mail_beacon() -> impl Strategy<Value = cfg::MailBeaconConfig> {
    (nonzero(any_duration()), vec(port_name(), 0..2), any::<bool>(), any::<bool>()).prop_map(
        |(every, ports, headers, mail_for)| cfg::MailBeaconConfig {
            every,
            ports,
            headers,
            mail_for,
        },
    )
}

fn wp() -> impl Strategy<Value = cfg::WpConfig> {
    vec(wp_address(), 0..2).prop_map(|broadcast_to| cfg::WpConfig { broadcast_to })
}

type MailSettings = (
    bool,
    Option<station::Id>,
    Option<cfg::WpConfig>,
    cfg::Lifetimes,
    Option<cfg::MaintConfig>,
    Option<cfg::MailBeaconConfig>,
    Option<ha::Address>,
    Charset,
);

fn charset() -> impl Strategy<Value = Charset> {
    "[A-Za-z0-9._+-]{1,40}".prop_map(|name| name.parse().unwrap())
}

fn mail_settings(continents: ha::Continents) -> impl Strategy<Value = MailSettings> {
    (
        any::<bool>(),
        option::of(any::<station::Id>()),
        option::of(wp()),
        lifetimes(),
        option::of(maint()),
        option::of(mail_beacon()),
        option::of(route(continents)),
        charset(),
    )
}

type MailRest = (
    bool,
    bool,
    Vec<ForwardRemoteConfig>,
    cfg::MailFilterConfig,
    (bool, Duration),
    Vec<Address>,
    cfg::Listeners,
    Option<services::AbtpService>,
);

fn mail_rest(continents: ha::Continents) -> impl Strategy<Value = MailRest> {
    (
        any::<bool>(),
        any::<bool>(),
        vec(forward_remote(continents), 0..2),
        filters(),
        (any::<bool>(), duration()),
        addresses(),
        listeners(),
        option::of(
            vec(radio_address(), 0..2)
                .prop_map(|address| services::AbtpService::new(address).unwrap()),
        ),
    )
}

fn mail() -> BoxedStrategy<MailConfig> {
    prop::sample::select(vec![ha::Continents::TwoLetter, ha::Continents::FourLetter])
        .prop_flat_map(|continents| {
            (mail_settings(continents), mail_rest(continents)).prop_map(
                move |(
                    (srp, operator, wp, lifetimes, maint, beacon, hierarchical_address, charset),
                    (
                        forward_personal_to_many,
                        sys_messages_to_sysop,
                        forward_remotes,
                        filters,
                        (enabled, reselect_interval),
                        address,
                        listeners,
                        abtp,
                    ),
                )| MailConfig {
                    srp,
                    operator,
                    wp,
                    lifetimes,
                    maint,
                    beacon,
                    hierarchical_address,
                    charset,
                    continents,
                    forward_personal_to_many,
                    sys_messages_to_sysop,
                    forward_remotes,
                    filters,
                    autofwd: cfg::AutofwdConfig { enabled, reselect_interval },
                    address,
                    listeners,
                    abtp,
                },
            )
        })
        .boxed()
}

fn service_name() -> impl Strategy<Value = services::Name> {
    "(?s).{1,12}".prop_map(|name| services::Name::parse(&name).unwrap())
}

fn destination() -> impl Strategy<Value = services::Destination> {
    prop_oneof![
        Just(services::Destination::Node),
        service_name().prop_map(services::Destination::Service),
    ]
}

fn spawn() -> BoxedStrategy<services::SpawnServiceConfig> {
    let attach = prop_oneof![
        Just(services::Attach::Tty),
        Just(services::Attach::Socket),
        any::<bool>().prop_map(|signals| services::Attach::Pty { signals }),
    ];
    (service_name(), "(?s).{1,12}", texts(), attach, addresses())
        .prop_map(|(name, program, args, attach, address)| services::SpawnServiceConfig {
            name,
            program: services::Program::parse(program).unwrap(),
            args: args.into_iter().map(Into::into).collect(),
            attach,
            address,
        })
        .boxed()
}

fn command_line() -> impl Strategy<Value = CommandLine> {
    ("(?s).{1,12}", texts()).prop_map(|(program, args)| CommandLine {
        program: services::Program::parse(program).unwrap(),
        args: args.into_iter().map(Into::into).collect(),
    })
}

fn programs() -> BoxedStrategy<Programs> {
    let program = || option::of(command_line());
    (
        vec(command_line(), 0..3),
        vec(command_line(), 0..3),
        program(),
        program(),
        program(),
        program(),
    )
        .prop_map(|(modem, ipmodemd, packetd, aprsd, ipgated, kissemud)| Programs {
            modem,
            ipmodemd,
            packetd,
            aprsd,
            ipgated,
            kissemud,
        })
        .boxed()
}

fn gateway() -> BoxedStrategy<services::GatewayServiceConfig> {
    let call = prop_oneof![
        (port_name(), any::<station::Id>(), vec(any::<station::Id>(), 0..2))
            .prop_map(|(port, dst, via)| GatewayCall::Ax25 { port, dst, via }),
        any::<station::Id>().prop_map(|dst| GatewayCall::Netrom { dst }),
    ];
    (service_name(), call, addresses())
        .prop_map(|(name, call, address)| services::GatewayServiceConfig { name, call, address })
        .boxed()
}

fn chat() -> BoxedStrategy<cfg::ChatConfig> {
    let link = (any::<station::Id>(), option::of(alias()))
        .prop_map(|(remote, alias)| cfg::ChatLinkConfig { remote, alias });
    (addresses(), text(), vec(link, 0..2))
        .prop_map(|(address, welcome, links)| cfg::ChatConfig { address, welcome, links })
        .boxed()
}

fn convers() -> BoxedStrategy<cfg::ConversConfig> {
    let channels = vec((text().prop_map(|n| n.to_ascii_lowercase()), any::<u32>()), 0..2)
        .prop_map(|pairs| pairs.into_iter().collect::<BTreeMap<_, _>>());
    let host = "\\S{1,10}".prop_map(|name| name.parse::<chatd_client::convers::Name>().unwrap());
    (addresses(), option::of(host), channels, vec(any::<station::Id>(), 0..2))
        .prop_map(|(address, host, channels, links)| cfg::ConversConfig {
            address,
            host,
            channels,
            links,
        })
        .boxed()
}

fn beacon() -> BoxedStrategy<services::BeaconConfig> {
    (
        text(),
        text(),
        option::of(any::<station::Id>()),
        any::<station::Id>(),
        vec(any::<station::Id>(), 0..2),
        vec(port_name(), 0..2),
        spanned(),
    )
        .prop_map(|(name, text, from, to, via, ports, every)| services::BeaconConfig {
            name,
            from,
            to,
            via,
            ports,
            every,
            text,
        })
        .boxed()
}

type RadioServices = (
    Option<services::NodeService>,
    Vec<services::BeaconConfig>,
    Option<services::HeardConfig>,
    Option<cfg::AprsConfig>,
);

fn radio_services() -> impl Strategy<Value = RadioServices> {
    (
        option::of(node_service()),
        vec(beacon(), 0..2),
        option::of(
            (1usize.., spanned()).prop_map(|(keep, every)| services::HeardConfig { keep, every }),
        ),
        option::of(
            (daemon_address(), option::of(text()))
                .prop_map(|(address, icon_file)| cfg::AprsConfig { address, icon_file }),
        ),
    )
}

type InternetServices = (
    Option<cfg::TelnetConfig>,
    Option<cfg::SshConfig>,
    Option<cfg::HttpConfig>,
    Option<cfg::FingerConfig>,
    Option<cfg::RelayConfig>,
);

fn internet_services() -> impl Strategy<Value = InternetServices> {
    (
        option::of(
            (bindings(), transmit())
                .prop_map(|(tcp, transmit)| cfg::TelnetConfig { tcp, transmit }),
        ),
        option::of(
            (bindings(), option::of(path()))
                .prop_map(|(tcp, host_key)| cfg::SshConfig { tcp, host_key }),
        ),
        option::of(bindings().prop_map(|tcp| cfg::HttpConfig { tcp })),
        option::of(bindings().prop_map(|tcp| cfg::FingerConfig { tcp })),
        option::of(bindings().prop_map(|tcp| cfg::RelayConfig { tcp })),
    )
}

type ApplicationServices = (
    Option<MailConfig>,
    Option<cfg::ChatConfig>,
    Option<cfg::ConversConfig>,
    Vec<services::SpawnServiceConfig>,
    Vec<services::GatewayServiceConfig>,
);

fn application_services() -> impl Strategy<Value = ApplicationServices> {
    (
        option::of(mail()),
        option::of(chat()),
        option::of(convers()),
        vec(spawn(), 0..2),
        vec(gateway(), 0..2),
    )
}

fn services() -> BoxedStrategy<ServicesConfig> {
    (radio_services(), internet_services(), application_services())
        .prop_map(
            |(
                (node, beacons, heard, aprs),
                (telnet, ssh, http, finger, relay),
                (bbs, chat, convers, spawn, gateway),
            )| ServicesConfig {
                node,
                beacons,
                heard,
                aprs,
                telnet,
                ssh,
                http,
                finger,
                bbs,
                chat,
                convers,
                relay,
                spawn,
                gateway,
            },
        )
        .boxed()
}

fn isp() -> BoxedStrategy<cfg::IspConfig> {
    let account = (text(), text()).prop_map(|(name, password)| cfg::Credentials { name, password });
    let smtp = (text(), any::<u16>(), security(), any::<bool>(), text());
    let pop3 = (text(), any::<u16>(), security());
    (
        account,
        option::of(smtp),
        option::of(pop3),
        any::<bool>(),
        option::of(text()),
        nonzero(duration())
            .prop_filter("polled no oftener than 30s", |d| *d >= Duration::from_secs(30)),
        option::of("[^\\s\\pC]+".prop_map(|text| message::At::new(&text).unwrap())),
    )
        .prop_filter("an ISP sends or receives", |(_, smtp, pop3, ..)| {
            smtp.is_some() || pop3.is_some()
        })
        .prop_map(|(account, smtp, pop3, gmail_mode, my_domain, poll_interval, remote_email)| {
            cfg::IspConfig {
                smtp: smtp.map(|(host, port, security, authenticated, ehlo_name)| {
                    cfg::SmtpAccount {
                        host,
                        port,
                        security,
                        login: authenticated.then(|| account.clone()),
                        ehlo_name,
                    }
                }),
                pop3: pop3.map(|(host, port, security)| cfg::Pop3Account {
                    host,
                    port,
                    security,
                    login: account.clone(),
                }),
                gmail_mode,
                my_domain: my_domain.unwrap_or_else(|| "ubb.local".to_owned()),
                poll_interval,
                remote_email,
            }
        })
        .boxed()
}

fn presenting(offered: Option<&ServicesConfig>) -> Option<cfg::Tls> {
    offered
        .is_some_and(|s| s.bindings().any(|b| b.tls == Some(services::Tls::Station)))
        .then_some(cfg::Tls::SelfSigned)
}

type Identity = (
    Option<identity::Netrom>,
    Option<identity::Rose>,
    Option<flexnet::wire::Node>,
    Option<urf::arngll::Address>,
    Vec<identity::Port>,
    identity::Reserve,
);

fn x121() -> impl Strategy<Value = urf::rose::Address> {
    "[0-9]{10}".prop_map(|digits| digits.parse::<urf::rose::Address>().unwrap())
}

fn rose_route() -> impl Strategy<Value = rose::wire::Route> {
    ("[0-9]{1,10}", 0u32..=10, any::<station::Id>(), port_name()).prop_map(
        |(prefix, digits, neighbor, port)| rose::wire::Route {
            prefix: format!("{prefix:0<10}").parse::<urf::rose::Address>().unwrap(),
            digits: Bounded::new(digits).unwrap(),
            neighbor,
            port,
        },
    )
}

fn named_nodes() -> impl Strategy<Value = Vec<rose::wire::NamedNode>> {
    proptest::collection::btree_map(any::<station::Id>(), x121(), 0..3).prop_map(|nodes| {
        nodes.into_iter().map(|(ax25, address)| rose::wire::NamedNode { ax25, address }).collect()
    })
}

fn far_ends() -> impl Strategy<Value = rose::wire::FarEnds> {
    let prefix = (x121(), 0u32..=10).prop_map(|(address, digits)| address.prefix(digits));
    let options = some_of().prop_filter("an option", |options| !options.is_empty());
    proptest::collection::btree_map(prefix, options, 0..3)
}

fn some_of<T: IntoEnumIterator + Clone + Ord + std::fmt::Debug + 'static>()
-> impl Strategy<Value = BTreeSet<T>> {
    let every: Vec<T> = T::iter().collect();
    let most = every.len();
    btree_set(proptest::sample::select(every), 0..=most)
}

fn rose_node() -> impl Strategy<Value = rose::wire::Node> {
    (any::<station::Id>(), x121(), vec(x121(), 0..3), far_ends()).prop_map(
        |(ax25, address, coverage, far_ends)| rose::wire::Node {
            ax25,
            address,
            coverage,
            far_ends,
        },
    )
}

fn flexnet_node() -> impl Strategy<Value = flexnet::wire::Node> {
    let neighbor = (any::<station::Id>(), port_name(), any::<bool>(), any::<bool>()).prop_map(
        |(id, port, passive, relaxed)| (id, flexnet::wire::Neighbor { port, passive, relaxed }),
    );
    (any::<station::Id>(), any::<station::Id>(), vec(neighbor, 0..3)).prop_map(
        |(one, other, neighbors)| {
            let ssids = [one.ssid().min(other.ssid()), one.ssid().max(other.ssid())];
            let ssids = station::SsidRange::new(ssids[0], ssids[1]).unwrap();
            let addresses = flexnet::Addresses { callsign: one.callsign(), ssids };
            let neighbors = neighbors.into_iter().filter(|(at, _)| !addresses.contains(*at));
            flexnet::wire::Node { addresses, neighbors: neighbors.collect() }
        },
    )
}

fn negative_limit() -> impl Strategy<Value = NegativeLimit> {
    option::of(spanned())
        .prop_map(|limit| limit.and_then(NegativeLimit::after).unwrap_or(NegativeLimit::NONE))
}

fn identity() -> BoxedStrategy<Identity> {
    let inp3 =
        option::of(negative_limit().prop_map(|negative_limit| Inp3Settings { negative_limit }));
    let netrom_route = (any::<station::Id>(), port_name(), 1u8..=255, inp3).prop_map(
        |(neighbor, port, quality, inp3)| identity::NetromRoute {
            neighbor,
            port,
            quality: Quality::new(quality).unwrap(),
            inp3,
        },
    );
    let netrom = (any::<station::Id>(), vec(netrom_route, 0..3))
        .prop_map(|(id, routes)| identity::Netrom { id, routes });
    let rose = (rose_node(), vec(rose_route(), 0..3), named_nodes())
        .prop_map(|(node, routes, named_nodes)| identity::Rose { node, routes, named_nodes });
    let arngll = "[A-Z][A-Z0-9]{0,5}".prop_map(|text| urf::arngll::Address::parse(&text).unwrap());
    let mode = (
        prop_oneof![Just(Modulation::Afsk1200), Just(Modulation::G3ruh9600)],
        prop_oneof![Just(Framing::Hdlc), Just(Framing::Il2p), Just(Framing::Il2pc)],
    )
        .prop_map(|(modulation, framing)| Mode { modulation, framing });
    let neighbor = (
        any::<station::Id>(),
        vec(any::<station::Id>(), 0..=8),
        option::of(mode),
        option::of(max_calls()),
        (some_of(), some_of(), any::<[bool; 3]>()).prop_map(
            |(link, call, [no_diagnostics, dce_when_restarts_cross, calls_survive_link_reset])| {
                NeighborOptions {
                    link,
                    call,
                    no_diagnostics,
                    dce_when_restarts_cross,
                    calls_survive_link_reset,
                }
            },
        ),
    )
        .prop_map(|(address, via, mode, max_calls, options)| identity::PortNeighbor {
            address,
            via: Path::new(via).unwrap(),
            mode,
            max_calls,
            options,
        });
    let port = (
        port_name(),
        option::of(any::<station::Id>()),
        vec(any::<station::Id>(), 0..3),
        vec(neighbor, 0..3),
    )
        .prop_map(|(port, address, digipeat, neighbors)| identity::Port {
            identity: PortIdentity { port, address, digipeat },
            neighbors,
        });
    let reserve = (btree_set(any::<station::Id>(), 0..3), btree_set(x121(), 0..3));
    let flexnet = option::of(flexnet_node());
    (option::of(netrom), option::of(rose), flexnet, option::of(arngll), vec(port, 0..3), reserve)
        .prop_map(|(netrom, rose, flexnet, arngll, ports, reserve)| {
            let reserve = reservable(netrom.as_ref(), rose.as_ref(), reserve);
            (netrom, rose, flexnet, arngll, ports, reserve)
        })
        .boxed()
}

fn reservable(
    netrom: Option<&identity::Netrom>,
    rose: Option<&identity::Rose>,
    (mut stations, mut numbers): (BTreeSet<station::Id>, BTreeSet<urf::rose::Address>),
) -> identity::Reserve {
    stations.retain(|address| netrom.is_some_and(|netrom| netrom.id != *address));
    numbers
        .retain(|address| rose.is_some_and(|rose| !rose.node.all_addresses().contains(*address)));
    identity::Reserve { netrom: stations, rose: numbers }
}

fn station_config() -> BoxedStrategy<crate::Config> {
    let tls = prop_oneof![
        (path(), path()).prop_map(|(cert, key)| cfg::Tls::Pem { cert, key }),
        Just(cfg::Tls::SelfSigned),
    ];
    let telemetry = (option::of(text()), option::of(text()), text()).prop_map(
        |(otlp_endpoint, service_name, log_filter)| urf::telemetry::TelemetryConfig {
            otlp_endpoint,
            service_name,
            log_filter,
        },
    );
    (
        station_stanza(),
        (identity(), option::of(configurations())),
        option::of(tls),
        option::of(
            (option::of(socket_path()), option::of(socket_path()), daemon_address()).prop_map(
                |(control, descriptors, address)| cfg::TncConfig { control, descriptors, address },
            ),
        ),
        option::of(services()),
        telemetry,
        (path(), path(), option::of(path()), option::of(path()), option::of(helpers())),
        option::of(isp()),
        option::of(ttylink()),
        programs(),
    )
        .prop_map(|(station, identity, tls, tnc, services, telemetry, kept, isp, ttylink, all)| {
            let programs = if tnc.is_some() {
                all
            } else {
                Programs { modem: all.modem, ipmodemd: all.ipmodemd, ..Programs::default() }
            };
            let (storage, sockets, users, messages, libexec) = kept;
            let tls = tls.or(presenting(services.as_ref()));
            let ((netrom, rose, flexnet, arngll, ports, reserve), lsockemud) = identity;
            let services = services.map(|mut services| {
                if let Some(node) = &mut services.node {
                    node.alias = node.alias.filter(|_| netrom.is_some());
                }
                services
            });
            let lsockemud = lsockemud.filter(|_| tnc.is_some()).map(|mut lsockemud| {
                lsockemud.interfaces.retain(|interface| match interface.addressing {
                    Addressing::Ax25 { .. } => true,
                    Addressing::Netrom { id, .. } => {
                        netrom.as_ref().is_some_and(|netrom| netrom.id != id)
                            && !reserve.netrom.contains(&id)
                    }
                    Addressing::Rose { address } => {
                        rose.as_ref()
                            .is_some_and(|rose| !rose.node.all_addresses().contains(address))
                            && !reserve.rose.contains(&address)
                    }
                });
                lsockemud
            });
            crate::Config {
                station,
                netrom,
                rose,
                flexnet,
                arngll,
                ports,
                reserve,
                lsockemud,
                tls,
                tnc,
                services,
                telemetry,
                storage: cfg::StorageConfig {
                    config_file_path: "/nonexistent/station.kdl".into(),
                    dir: storage,
                    sockets,
                },
                isp,
                ttylink,
                userd: cfg::UserdConfig { storage: users },
                messagesd: cfg::MessagesdConfig { storage: messages },
                programs,
                libexec,
            }
        })
        .boxed()
}

fn ttylink() -> BoxedStrategy<ttylink::TtyLink> {
    let answering = (any::<station::Id>(), vec(radio_address(), 0..2), option::of(socket()))
        .prop_map(|(first, rest, tcp)| {
            let mut list = vec![Address::Ax25 { id: first, ports: Ports::Every }];
            list.extend(rest);
            list.extend(
                tcp.map(|addr| Address::Tcp(crate::services::TcpBinding { addr, tls: None })),
            );
            list
        });
    let operator = (
        socket(),
        any::<station::Callsign>(),
        (1usize..).prop_map(|n| NonZeroUsize::new(n).unwrap()),
        option::of(text()),
        option::of(text()),
    )
        .prop_map(|(address, callsign, slots, busy, away)| ttylink::Operator {
            address,
            callsign,
            slots,
            busy,
            away,
        });
    (answering, operator)
        .prop_map(|(addresses, operator)| ttylink::TtyLink { addresses, operator })
        .boxed()
}

#[test]
fn fingers_stanza_is_its_block_with_each_address_and_its_certificate() {
    let address = |port, tls| services::TcpBinding { addr: ([127, 0, 0, 1], port).into(), tls };
    let own = services::TlsConfig { cert: "/own/cert.pem".into(), key: "/own/key.pem".into() };
    let bindings = vec![address(79, None), address(80, Some(services::Tls::Own(own)))];
    let finger = cfg::FingerConfig { tcp: bindings.try_into().unwrap() };
    assert_eq!(
        finger.stanza(),
        "finger {\n    address \"tcp\" \"127.0.0.1\" 79\n    \
         address \"tcp\" \"127.0.0.1\" 80 {\n        tls {\n            \
         cert \"/own/cert.pem\"\n            key \"/own/key.pem\"\n        }\n    }\n}\n"
    );
}

fn on_port(port: u16) -> Bindings {
    let binding = TcpBinding { addr: ([127, 0, 0, 1], port).into(), tls: None };
    Bindings::new(vec![binding]).unwrap()
}

#[test]
fn a_mail_protocols_stanza_is_its_own_block_and_not_the_bbss() {
    let block = |name, port| format!("{name} {{\n    address \"tcp\" \"127.0.0.1\" {port}\n}}\n");
    assert_eq!(cfg::SmtpConfig { tcp: on_port(25) }.stanza(), block("smtp", 25));
    assert_eq!(cfg::Pop3Config { tcp: on_port(110) }.stanza(), block("pop3", 110));
    assert_eq!(cfg::NntpConfig { tcp: on_port(119) }.stanza(), block("nntp", 119));
    assert_eq!(cfg::ImapConfig { tcp: on_port(143) }.stanza(), block("imap", 143));
}

#[test]
fn ftps_stanza_has_the_passive_ports() {
    let port = |n| NonZeroU16::new(n).unwrap();
    let passive_ports = cfg::PortRange::new(port(60000), port(60100)).unwrap();
    let ftp = cfg::FtpConfig { tcp: on_port(21), passive_ports };
    assert_eq!(
        ftp.stanza(),
        "ftp {\n    address \"tcp\" \"127.0.0.1\" 21\n    passive_ports 60000 60100\n}\n"
    );
}

#[test]
fn the_relays_stanza_is_its_block_with_its_address() {
    let relay = cfg::RelayConfig { tcp: on_port(8772) };
    assert_eq!(relay.stanza(), "relay {\n    address \"tcp\" \"127.0.0.1\" 8772\n}\n");
}

#[test]
fn rfmsgsfwds_stanza_describes_one_partner_and_reads_back_the_same() {
    let mut w1aw = cfg::ForwardRemoteConfig::new("W1AW".parse::<station::Id>().unwrap());
    w1aw.connect_script = vec!["C W1AW".to_owned()];
    let vk2dot = cfg::ForwardRemoteConfig::new("VK2DOT".parse::<station::Id>().unwrap());
    let mail =
        cfg::MailConfig { forward_remotes: vec![w1aw.clone(), vk2dot], ..Default::default() };
    let stanza = urf::service::stanza("rfmsgsfwd", &mail.rfmsgsfwd_stanza(&w1aw)).unwrap();
    let read = cfg::MailConfig::parse(&stanza).unwrap();
    assert_eq!(read, cfg::MailConfig { forward_remotes: vec![w1aw], ..Default::default() });
}

#[test]
fn the_bbs_is_written_with_its_hierarchical_address_and_its_whitepages_block() {
    let bbs = cfg::MailConfig {
        hierarchical_address: ha::Address::of_route("N7LEM.#AZ.USA.NA", ha::Continents::TwoLetter),
        wp: Some(cfg::WpConfig { broadcast_to: vec!["WP@W1AW".parse().unwrap()] }),
        ..Default::default()
    };
    assert_eq!(
        super::document(vec![super::mail(&bbs)]),
        r##"bbs {
    whitepages {
        broadcast_to "WP@W1AW"
    }
    srp #false
    personal_lifetime_days 30
    bulletin_lifetime_days 30
    traffic_lifetime_days 30
    bid_lifetime_days 60
    max_age_days 30
    four_char_continents #false
    forward_personal_to_many #false
    sys_messages_to_sysop #false
    filters {
        filter_wp_bulls #false
        dont_check_from_call #false
        refuse_bulls #false
    }
    autofwd {
        enabled #false
        reselect_interval 3600
    }
    address "hierarchical" "N7LEM.#AZ.USA.NA.WW"
}
"##
    );
}

#[test]
fn a_partner_is_written_with_its_hierarchical_address() {
    let partner = cfg::ForwardRemoteConfig {
        hierarchical_address: ha::Address::of_route("W1AW.CT.USA.NA", ha::Continents::TwoLetter),
        ..cfg::ForwardRemoteConfig::new("W1AW".parse::<station::Id>().unwrap())
    };
    assert_eq!(
        cfg::MailConfig::default().rfmsgsfwd_stanza(&partner),
        r#"rfmsgsfwd {
    four_char_continents #false
    forward_remote {
        id "W1AW"
        enabled #true
        fwd_interval 3600
        reverse_flag #false
        max_fbb_block_size 10000
        allow_b1 #false
        allow_b2 #false
        allow_didadit #false
        personal_only #false
        send_new #false
        con_timeout 120
        address "hierarchical" "W1AW.CT.USA.NA.WW"
    }
}
"#
    );
}

#[test]
fn a_station_block_says_how_long_a_shutdown_waits() {
    let mut config = testing::parse(
        "station {\n    id \"N7LEM\"\n    storage \"/var/lib/urf\"\n    sockets \"/run/urf\"\n}\n",
    )
    .unwrap();
    config.station.shutdown_grace = Duration::from_secs(300);
    assert_eq!(
        super::document(vec![super::station_stanza(&config)]),
        "station {\n    id \"N7LEM\"\n    info \"\"\n    locator \"\"\n    storage \"/var/lib/urf\"\n    \
         sockets \"/run/urf\"\n    \
         password_hash {\n        memory_kib 19456\n        passes 2\n        lanes 1\n    }\n    \
         shutdown_grace 300\n    idle_limit 300\n}\n"
    );
}

#[test]
fn a_rose_block_is_written_with_its_named_nodes_and_its_far_ends_options_in_one_order() {
    let address = |digits: &str| digits.parse::<urf::rose::Address>().unwrap();
    let rose = identity::Rose {
        node: rose::wire::Node {
            ax25: "KZ2X".parse::<station::Id>().unwrap(),
            address: address("3100123456"),
            coverage: vec![],
            far_ends: rose::wire::FarEnds::from([
                (
                    address("2080000000").prefix(4),
                    BTreeSet::from([
                        rose::wire::Workaround::NoInterrupts,
                        rose::wire::Workaround::MessagePerPacket,
                    ]),
                ),
                (
                    address("0000000000").prefix(0),
                    BTreeSet::from([rose::wire::Workaround::NoInterrupts]),
                ),
            ]),
        },
        routes: vec![],
        named_nodes: vec![rose::wire::NamedNode {
            ax25: "F6BVP-10".parse::<station::Id>().unwrap(),
            address: address("2080175526"),
        }],
    };
    assert_eq!(
        super::document(vec![super::rose(&rose)]),
        "rose {\n    ax25 \"KZ2X\"\n    address \"3100123456\"\n    \
         node \"2080175526\" \"F6BVP-10\"\n    \
         prefix \"0\" mask=0 {\n        options {\n            nointerrupts\n        }\n    }\n    \
         prefix \"2080\" {\n        options {\n            \
         message_per_packet\n            nointerrupts\n        }\n    }\n}\n"
    );
}

#[test]
fn the_flexnet_node_is_written_with_its_highest_ssid_and_which_neighbors_are_passive() {
    let port = "vhf".parse::<port::Name>().unwrap();
    let id = |text: &str| text.parse::<station::Id>().unwrap();
    let neighbor =
        |passive| flexnet::wire::Neighbor { port: port.clone(), passive, relaxed: false };
    let node = flexnet::wire::Node {
        addresses: flexnet::Addresses {
            callsign: id("KZ2X").callsign(),
            ssids: station::SsidRange::new(station::Ssid::S3, station::Ssid::S9).unwrap(),
        },
        neighbors: [(id("N7LEM"), neighbor(false)), (id("DB0FHN"), neighbor(true))].into(),
    };
    assert_eq!(
        super::document(vec![super::flexnet(&node)]),
        "flexnet {\n    id \"KZ2X-3\"\n    highest_ssid 9\n    \
         neighbor \"DB0FHN\" port=\"vhf\" passive=#true\n    \
         neighbor \"N7LEM\" port=\"vhf\"\n}\n"
    );
}

#[test]
fn a_relaxed_flexnet_neighbor_is_written_as_one_and_reads_back() {
    let id = |text: &str| text.parse::<station::Id>().unwrap();
    let neighbor = |passive| flexnet::wire::Neighbor {
        port: "vhf".parse::<port::Name>().unwrap(),
        passive,
        relaxed: true,
    };
    let node = flexnet::wire::Node {
        addresses: flexnet::Addresses {
            callsign: id("N7LEM").callsign(),
            ssids: station::Ssid::S3.into(),
        },
        neighbors: [(id("VK2DOT"), neighbor(false)), (id("DB0FHN"), neighbor(true))].into(),
    };
    let written = super::document(vec![super::flexnet(&node)]);
    assert_eq!(
        written,
        "flexnet {\n    id \"N7LEM-3\"\n    \
         neighbor \"DB0FHN\" port=\"vhf\" passive=#true relaxed=#true\n    \
         neighbor \"VK2DOT\" port=\"vhf\" relaxed=#true\n}\n"
    );
    let read = urf::packet::identity::File::parse(&written).unwrap();
    assert_eq!(read.identity.station.flexnet, Some(node));
}

#[test]
fn a_flexnet_node_with_one_address_is_written_without_a_highest_ssid() {
    let callsign = "KZ2X".parse::<station::Id>().unwrap().callsign();
    let addresses = flexnet::Addresses { callsign, ssids: station::Ssid::S3.into() };
    let node = flexnet::wire::Node { addresses, neighbors: Default::default() };
    assert_eq!(super::document(vec![super::flexnet(&node)]), "flexnet {\n    id \"KZ2X-3\"\n}\n");
}

#[test]
fn a_ports_neighbors_limit_and_options_are_written_in_one_order() {
    let neighbor = identity::PortNeighbor {
        address: "K2ABC-7".parse::<station::Id>().unwrap(),
        via: Path::DIRECT,
        mode: None,
        max_calls: MaxCalls::try_from(254).ok(),
        options: NeighborOptions {
            link: BTreeSet::from([ax25::wire::Workaround::LongInfoFields]),
            call: BTreeSet::from([
                rose::wire::Workaround::NoInterrupts,
                rose::wire::Workaround::MessagePerPacket,
            ]),
            no_diagnostics: true,
            dce_when_restarts_cross: true,
            calls_survive_link_reset: true,
        },
    };
    let port = identity::Port {
        identity: PortIdentity {
            port: "vhf".parse::<port::Name>().unwrap(),
            address: None,
            digipeat: Vec::new(),
        },
        neighbors: vec![neighbor],
    };
    assert_eq!(
        super::document(vec![super::port(&port)]),
        "port \"vhf\" {\n    neighbor \"K2ABC-7\" max_calls=254 {\n        options {\n            \
         long_info_fields\n            message_per_packet\n            nointerrupts\n            \
         nodiagnostics\n            dce_when_restarts_cross\n            \
         calls_survive_link_reset\n        }\n    }\n}\n"
    );
}

#[test]
fn each_program_is_written_with_its_arguments_in_the_order_they_are_started() {
    let line = |program: &str, args: &[&str]| CommandLine {
        program: services::Program::parse(program).unwrap(),
        args: args.iter().map(Into::into).collect(),
    };
    let programs = Programs {
        modem: vec![line("timberwolf", &["/etc/urf/timberwolf.kdl"])],
        ipmodemd: vec![
            line("ipmodemd", &["/etc/urf/axudp.kdl"]),
            line("ipmodemd", &["/etc/urf/axtcp.kdl"]),
        ],
        packetd: Some(line("packetd", &["/etc/urf/packetd.kdl"])),
        kissemud: Some(line("/opt/urf/kissemud", &["/etc/urf/kissemud.kdl"])),
        ..Programs::default()
    };
    assert_eq!(
        super::document(vec![super::programs(&programs)]),
        "programs {\n    modem \"timberwolf\" \"/etc/urf/timberwolf.kdl\"\n    \
         ipmodemd \"ipmodemd\" \"/etc/urf/axudp.kdl\"\n    ipmodemd \"ipmodemd\" \"/etc/urf/axtcp.kdl\"\n    \
         packetd \"packetd\" \"/etc/urf/packetd.kdl\"\n    \
         kissemud \"/opt/urf/kissemud\" \"/etc/urf/kissemud.kdl\"\n}\n"
    );
}

#[test]
fn a_telnet_listeners_stanza_says_its_service_or_the_node_srp_and_who_may_transmit() {
    let stanza = |destination| {
        listener::Telnet { destination, srp: true, unproved_may_transmit: false }.stanza()
    };
    assert_eq!(
        stanza(services::Destination::Service(services::Name::given("WX"))),
        "telnet {\n    service \"WX\"\n    srp #true\n    unproved_may_transmit #false\n}\n"
    );
    assert_eq!(
        stanza(services::Destination::Node),
        "telnet {\n    node\n    srp #true\n    unproved_may_transmit #false\n}\n"
    );
}

#[test]
fn an_ssh_listeners_stanza_says_its_host_key_and_the_node_its_service_or_its_operator() {
    let host_key = PathBuf::from("/var/lib/urf/ssh_host_key");
    let node = listener::Serves::Destination(services::Destination::Node);
    let service = services::Destination::Service(services::Name::given("ssh"));
    let service = listener::Serves::Destination(service);
    let operator = listener::Serves::Operator("KZ2X".parse::<station::Callsign>().unwrap());
    let stanza = |serves| listener::Ssh { host_key: host_key.clone(), serves }.stanza();
    assert_eq!(stanza(node), "ssh {\n    host_key \"/var/lib/urf/ssh_host_key\"\n    node\n}\n");
    assert_eq!(
        stanza(service),
        "ssh {\n    host_key \"/var/lib/urf/ssh_host_key\"\n    service \"ssh\"\n}\n"
    );
    assert_eq!(
        stanza(operator),
        "ssh {\n    host_key \"/var/lib/urf/ssh_host_key\"\n    operator \"KZ2X\"\n}\n"
    );
}

#[test]
fn a_listeners_stanza_that_leaves_something_out_is_refused_with_what_is_wrong() {
    let telnet = |text: &str| {
        let settings = urf::service::stanza("telnet", text).unwrap();
        listener::Telnet::parse(&settings).unwrap_err().to_string()
    };
    let ssh = |text: &str| {
        let settings = urf::service::stanza("ssh", text).unwrap();
        listener::Ssh::parse(&settings).unwrap_err().to_string()
    };
    assert_eq!(telnet("telnet {\n}\n"), "missing required parameter: service");
    assert_eq!(
        telnet("telnet {\n    service \"\"\n}\n"),
        "invalid value for service: '' (a service name must not be empty)"
    );
    assert_eq!(telnet("telnet {\n    service \"WX\"\n}\n"), "missing required parameter: srp");
    assert_eq!(
        telnet("telnet {\n    node\n    service \"WX\"\n}\n"),
        "invalid value for service: 'WX' (the port is for the node or for a service)"
    );
    assert_eq!(ssh("ssh {\n    service \"ssh\"\n}\n"), "missing required parameter: host_key");
    assert_eq!(ssh("ssh {\n    host_key \"/k\"\n}\n"), "missing required parameter: service");
    assert_eq!(
        ssh("ssh {\n    host_key \"/k\"\n    service \"ssh\"\n    operator \"KZ2X\"\n}\n"),
        "invalid value for operator: 'KZ2X' (the port is for a service or for the operator)"
    );
    assert_eq!(
        ssh("ssh {\n    host_key \"/k\"\n    node\n    operator \"KZ2X\"\n}\n"),
        "invalid value for operator: 'KZ2X' (the port is for the node or for the operator)"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_station_config_parses_back_from_what_it_renders(config in station_config()) {
        let text = super::station_config(&config);
        let parsed = testing::parse(&text);
        prop_assert_eq!(parsed.map_err(|e| format!("{e}\n{text}")), Ok(config));
    }

    #[test]
    fn an_ftp_stanza_is_read_back_as_the_settings_it_was_written_from(
        tcp in bindings(),
        passive_ports in port_range(),
    ) {
        let ftp = cfg::FtpConfig { tcp, passive_ports };
        let settings = urf::service::stanza("ftp", &ftp.stanza()).unwrap();
        prop_assert_eq!(cfg::FtpConfig::parse(&settings).unwrap(), Some(ftp));
    }

    #[test]
    fn a_telnet_listeners_stanza_is_read_back_as_the_settings_it_was_written_from(
        destination in destination(),
        srp in any::<bool>(),
        unproved_may_transmit in any::<bool>(),
    ) {
        let telnet = listener::Telnet { destination, srp, unproved_may_transmit };
        let settings = urf::service::stanza("telnet", &telnet.stanza()).unwrap();
        prop_assert_eq!(listener::Telnet::parse(&settings).unwrap(), telnet);
    }

    #[test]
    fn an_ssh_listeners_stanza_is_read_back_as_the_settings_it_was_written_from(
        host_key in path(),
        serves in prop_oneof![
            destination().prop_map(listener::Serves::Destination),
            "[A-Z]{1,2}[0-9][A-Z]{1,3}".prop_map(|callsign| {
                listener::Serves::Operator(callsign.parse::<station::Callsign>().unwrap())
            }),
        ],
    ) {
        let ssh = listener::Ssh { host_key, serves };
        let settings = urf::service::stanza("ssh", &ssh.stanza()).unwrap();
        prop_assert_eq!(listener::Ssh::parse(&settings).unwrap(), ssh);
    }

    #[test]
    fn any_values_are_a_telnet_and_an_ssh_listeners_settings_or_are_refused(
        texts in vec(".{0,16}", 3),
        flags in vec(any::<bool>(), 2),
    ) {
        let text = format!(
            "service {:?}\noperator {:?}\nhost_key {:?}\nsrp #{}\nunproved_may_transmit #{}\n",
            texts[0], texts[1], texts[2], flags[0], flags[1],
        );
        if let Ok(settings) = text.parse::<kdl::KdlDocument>() {
            let _ = listener::Telnet::parse(&settings);
            let _ = listener::Ssh::parse(&settings);
        }
    }

    #[test]
    fn any_text_is_a_station_config_or_is_refused(bytes in vec(any::<u8>(), 0..512)) {
        let text = String::from_utf8_lossy(&bytes);
        let _ = testing::parse(&text);
    }

    #[test]
    fn any_cut_of_a_rendered_config_parses_or_is_refused(
        config in station_config(),
        cut in any::<prop::sample::Index>(),
    ) {
        let text = super::station_config(&config);
        let at = cut.index(text.len() + 1);
        let text = String::from_utf8_lossy(&text.as_bytes()[..at]);
        let _ = testing::parse(&text);
    }
}
