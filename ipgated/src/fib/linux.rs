// SPDX-License-Identifier: ISC

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use futures_util::{StreamExt, TryStreamExt};
use rtnetlink::packet_core::{NetlinkMessage, NetlinkPayload};
use rtnetlink::packet_route::RouteNetlinkMessage;
use rtnetlink::packet_route::address::{AddressAttribute, AddressMessage};
use rtnetlink::packet_route::link::{AfSpecInet6, AfSpecUnspec, In6AddrGenMode, LinkAttribute};
use rtnetlink::packet_route::route::{RouteAddress, RouteAttribute, RouteMessage};
use rtnetlink::{LinkUnspec, MulticastGroup, RouteMessageBuilder};
use urf::types::interface::Name;

use super::{Address, Change, Family, Kernel};
use crate::fib;

const LINK_LOCAL_PREFIX: u8 = 64;
const PACE: [(&str, &str); 4] = [
    ("retrans_time_ms", "5000"),
    ("ucast_solicit", "3"),
    ("mcast_solicit", "3"),
    ("unres_qlen", "1"),
];

type Messages = futures_util::stream::BoxStream<
    'static,
    (NetlinkMessage<RouteNetlinkMessage>, rtnetlink::sys::SocketAddr),
>;

pub(crate) struct Netlink {
    handle: rtnetlink::Handle,
    index: u32,
    name: String,
}

pub(crate) struct Changes(Messages);

fn failed(error: rtnetlink::Error) -> io::Error {
    io::Error::other(error)
}

impl Netlink {
    pub(crate) async fn open(name: &Name) -> io::Result<(Self, Changes)> {
        let (connection, handle, _) = rtnetlink::new_connection()?;
        tokio::spawn(connection);
        let link = handle.link().get().match_name(name.as_str()).execute().try_next().await;
        let link = link.map_err(failed)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let groups = [
            MulticastGroup::Ipv4Route,
            MulticastGroup::Ipv4Ifaddr,
            MulticastGroup::Ipv6Route,
            MulticastGroup::Ipv6Ifaddr,
        ];
        let (watching, _, messages) = rtnetlink::new_multicast_connection(&groups)?;
        tokio::spawn(watching);
        let name = name.as_str().to_owned();
        Ok((Self { handle, index: link.header.index, name }, Changes(messages.boxed())))
    }
}

impl fib::Changes for Changes {
    async fn next(&mut self) -> Option<Change> {
        loop {
            let (message, _) = self.0.next().await?;
            match message.payload {
                NetlinkPayload::InnerMessage(
                    RouteNetlinkMessage::NewRoute(_) | RouteNetlinkMessage::DelRoute(_),
                ) => return Some(Change::Routes),
                NetlinkPayload::InnerMessage(
                    RouteNetlinkMessage::NewAddress(_) | RouteNetlinkMessage::DelAddress(_),
                ) => return Some(Change::Addresses),
                _ => {}
            }
        }
    }
}

impl Kernel for Netlink {
    async fn next_hop(&self, destination: IpAddr) -> io::Result<IpAddr> {
        let asked = self.route_to(destination);
        let route = self.handle.route().get(asked).execute().try_next().await.map_err(failed)?;
        let gateway = route.iter().flat_map(|route| route.attributes.iter()).find_map(gateway);
        Ok(gateway.unwrap_or(destination))
    }

    async fn addresses(&self) -> io::Result<Vec<Address>> {
        let listed = self.handle.address().get().set_link_index_filter(self.index).execute();
        let messages: Vec<_> = listed.try_collect().await.map_err(failed)?;
        Ok(messages
            .into_iter()
            .filter_map(|message| {
                let prefix = message.header.prefix_len;
                local(&message.attributes).map(|address| Address { address, prefix })
            })
            .collect())
    }

    async fn pace_neighbors(&self, family: Family) -> io::Result<()> {
        let family = match family {
            Family::Ipv4 => "ipv4",
            Family::Ipv6 => "ipv6",
        };
        for (setting, value) in PACE {
            let path = format!("/proc/sys/net/{family}/neigh/{}/{setting}", self.name);
            tokio::fs::write(path, value).await?;
        }
        Ok(())
    }

    async fn own_link_local(&self, address: Ipv6Addr) -> io::Result<()> {
        self.generate_no_link_local().await?;
        let listed = self.handle.address().get().set_link_index_filter(self.index).execute();
        let messages: Vec<AddressMessage> = listed.try_collect().await.map_err(failed)?;
        let (held, strays): (Vec<_>, Vec<_>) = messages
            .into_iter()
            .filter_map(|message| link_local(&message).map(|at| (at, message)))
            .partition(|(at, _)| *at == address);
        for (_, stray) in strays {
            self.handle.address().del(stray).execute().await.map_err(failed)?;
        }
        if held.is_empty() {
            let adding = self.handle.address().add(self.index, address.into(), LINK_LOCAL_PREFIX);
            adding.execute().await.map_err(failed)?;
        }
        Ok(())
    }
}

impl Netlink {
    async fn generate_no_link_local(&self) -> io::Result<()> {
        let none = AfSpecInet6::AddrGenMode(In6AddrGenMode::None);
        let mode = LinkAttribute::AfSpecUnspec(vec![AfSpecUnspec::Inet6(vec![none])]);
        let link = LinkUnspec::new_with_index(self.index).append_extra_attribute(mode).build();
        self.handle.link().set(link).execute().await.map_err(failed)
    }

    fn route_to(&self, destination: IpAddr) -> RouteMessage {
        match destination {
            IpAddr::V4(at) => RouteMessageBuilder::<Ipv4Addr>::new()
                .destination_prefix(at, 32)
                .output_interface(self.index)
                .build(),
            IpAddr::V6(at) => RouteMessageBuilder::<Ipv6Addr>::new()
                .destination_prefix(at, 128)
                .output_interface(self.index)
                .build(),
        }
    }
}

fn gateway(attribute: &RouteAttribute) -> Option<IpAddr> {
    match attribute {
        RouteAttribute::Gateway(RouteAddress::Inet(gateway)) => Some(IpAddr::V4(*gateway)),
        RouteAttribute::Gateway(RouteAddress::Inet6(gateway)) => Some(IpAddr::V6(*gateway)),
        _ => None,
    }
}

fn local(attributes: &[AddressAttribute]) -> Option<IpAddr> {
    let named = attributes.iter().find_map(|attribute| match attribute {
        AddressAttribute::Local(address) => Some(*address),
        _ => None,
    });
    named.or_else(|| {
        attributes.iter().find_map(|attribute| match attribute {
            AddressAttribute::Address(IpAddr::V6(address)) => Some(IpAddr::V6(*address)),
            _ => None,
        })
    })
}

fn link_local(message: &AddressMessage) -> Option<Ipv6Addr> {
    match local(&message.attributes) {
        Some(IpAddr::V6(at)) if at.is_unicast_link_local() => Some(at),
        _ => None,
    }
}
