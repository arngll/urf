// SPDX-License-Identifier: ISC

use packet_api::v1;
use packet_api::v1::ax25::ax25_client::Ax25Client;
use packet_api::v1::packet_client::PacketClient;
use packet_api::v1::send_pkt_reply::Protocol as Sent;
use packet_api::v1::send_pkt_request::Packet;
use packet_api::v1::station_client::StationClient;
use tonic::{Response, Status};

use super::protocols::Line;
use super::{Control, Error, Handle};
use crate::packet::link::Port;
use crate::packet::wire::{Malformed, each};
use crate::station::wire::{Configuration, Info, NeighborStatus, Objects, Routes, ports};
use crate::{arngll, ax25, netrom};

impl Handle {
    async fn station<T, F, Fut>(&self, call: F) -> Result<T, Error>
    where
        F: Fn(StationClient<Line>) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        Ok(self.ask(|line| call(StationClient::new(line))).await?.1)
    }

    async fn send_pkt(&self, packet: Packet) -> Result<Sent, Error> {
        let (_, reply) = self
            .ask(|line| {
                let packet = Some(packet.clone());
                async move { PacketClient::new(line).send_pkt(v1::SendPktRequest { packet }).await }
            })
            .await?;
        Ok(reply.protocol.ok_or_else(|| Malformed::absent("sent.protocol"))?)
    }

    pub async fn send(&self, packet: ax25::wire::Send) -> Result<(), Error> {
        self.send_pkt(Packet::Ax25(packet.into())).await.map(drop)
    }

    pub async fn send_raw(&self, frame: ax25::wire::SendRaw) -> Result<(), Error> {
        self.send_pkt(Packet::Ax25Raw(frame.into())).await.map(drop)
    }

    pub async fn test(&self, test: ax25::wire::Test) -> Result<ax25::wire::Tested, Error> {
        let asked = v1::ax25::TestRequest::from(test);
        let (_, reply) = self
            .ask(|line| {
                let asked = asked.clone();
                async move { Ax25Client::new(line).test(asked).await }
            })
            .await?;
        Ok(reply.try_into()?)
    }

    pub async fn query(&self, query: ax25::wire::Query) -> Result<ax25::wire::Queried, Error> {
        let asked = v1::ax25::QueryRequest::from(query);
        let (_, reply) = self
            .ask(|line| {
                let asked = asked.clone();
                async move { Ax25Client::new(line).query(asked).await }
            })
            .await?;
        Ok(reply.try_into()?)
    }

    pub async fn send_arngll(
        &self,
        packet: arngll::wire::Send,
    ) -> Result<arngll::wire::Sent, Error> {
        match self.send_pkt(Packet::Arngll(packet.into())).await? {
            Sent::Arngll(sent) => Ok(sent.into()),
            Sent::Ax25(_) | Sent::Netrom(_) => {
                Err(Malformed::new("sent.protocol", "is another protocol's").into())
            }
        }
    }

    pub async fn send_datagram(&self, datagram: netrom::wire::Send) -> Result<(), Error> {
        self.send_pkt(Packet::Netrom(datagram.into())).await.map(drop)
    }
}

macro_rules! reads {
    ($($of:ident),+ $(,)?) => {$(
        impl $of {
            pub async fn configuration(&self) -> Result<Configuration, Error> {
                let reply = self.station(|mut station| async move {
                    station.configuration(v1::ConfigurationRequest {}).await
                });
                Ok(reply.await?.try_into()?)
            }

            pub async fn neighbors(&self) -> Result<Vec<NeighborStatus>, Error> {
                let reply = self.station(|mut station| async move {
                    station.neighbor_stat(v1::NeighborStatRequest {}).await
                });
                Ok(each(reply.await?.neighbors, "neighbors")?)
            }

            pub async fn routes(&self) -> Result<Routes, Error> {
                let reply =
                    self.station(
                        |mut station| async move { station.route_stat(v1::RouteStatRequest {}).await },
                    );
                Ok(reply.await?.try_into()?)
            }

            pub async fn info(&self) -> Result<Info, Error> {
                let reply =
                    self.station(|mut station| async move { station.info(v1::InfoRequest {}).await });
                Ok(reply.await?.try_into()?)
            }

            pub async fn ports(&self) -> Result<Vec<Port>, Error> {
                let reply =
                    self.station(|mut station| async move { station.ports(v1::PortsRequest {}).await });
                Ok(ports(reply.await?)?)
            }

            pub async fn objects(&self) -> Result<Objects, Error> {
                let reply =
                    self.station(|mut station| async move { station.objects(v1::ObjectsRequest {}).await });
                Ok(reply.await?.try_into()?)
            }
        }
    )+};
}

reads!(Handle, Control);
