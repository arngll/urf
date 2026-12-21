// SPDX-License-Identifier: ISC

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use packet_api::v1::send_pkt_reply::Protocol as Sent;
use packet_api::v1::send_pkt_request::Packet;
use packet_api::v1::station_client::StationClient;
use tonic::{Response, Status};

use super::protocols::Line;
use super::{Error, Handle};
use crate::wire::link::Port;
use crate::wire::station::{
    Configuration, Configure, Info, Neighbor, NeighborRemove, NeighborStatus, Objects, RouteRemove,
    Routes, ports,
};
use crate::wire::{Malformed, arngll, ax25, each, netrom, rose};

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

    pub async fn send(&self, packet: ax25::Send) -> Result<(), Error> {
        self.send_pkt(Packet::Ax25(packet.into())).await.map(drop)
    }

    pub async fn send_raw(&self, frame: ax25::SendRaw) -> Result<(), Error> {
        self.send_pkt(Packet::Ax25Raw(frame.into())).await.map(drop)
    }

    pub async fn send_arngll(&self, packet: arngll::Send) -> Result<arngll::Sent, Error> {
        match self.send_pkt(Packet::Arngll(packet.into())).await? {
            Sent::Arngll(sent) => Ok(sent.into()),
            Sent::Ax25(_) | Sent::Netrom(_) => {
                Err(Malformed::new("sent.protocol", "is another protocol's").into())
            }
        }
    }

    pub async fn send_datagram(&self, datagram: netrom::Send) -> Result<(), Error> {
        self.send_pkt(Packet::Netrom(datagram.into())).await.map(drop)
    }

    pub async fn configure(&self, configure: Configure) -> Result<u64, Error> {
        let request = v1::ConfigureRequest::from(configure);
        let call = |mut station: StationClient<Line>| {
            let request = request.clone();
            async move { station.configure(request).await }
        };
        Ok(self.station(call).await?.generation)
    }

    pub async fn configuration(&self) -> Result<Configuration, Error> {
        let reply = self.station(|mut station| async move {
            station.configuration(v1::ConfigurationRequest {}).await
        });
        Ok(reply.await?.try_into()?)
    }

    pub async fn neighbor_add(&self, neighbor: Neighbor) -> Result<(), Error> {
        let request = v1::NeighborAddRequest { neighbor: Some(neighbor.into()) };
        let call = |mut station: StationClient<Line>| {
            let request = request.clone();
            async move { station.neighbor_add(request).await }
        };
        self.station(call).await.map(drop)
    }

    pub async fn neighbor_remove(&self, neighbor: NeighborRemove) -> Result<(), Error> {
        let request = v1::NeighborRemoveRequest::from(neighbor);
        let call = |mut station: StationClient<Line>| {
            let request = request.clone();
            async move { station.neighbor_remove(request).await }
        };
        self.station(call).await.map(drop)
    }

    pub async fn neighbors(&self) -> Result<Vec<NeighborStatus>, Error> {
        let reply = self.station(|mut station| async move {
            station.neighbor_stat(v1::NeighborStatRequest {}).await
        });
        Ok(each(reply.await?.neighbors, "neighbors")?)
    }

    pub async fn route_add(&self, route: rose::RouteEntry) -> Result<(), Error> {
        let request = v1::RouteAddRequest { rose: Some(route.into()) };
        let call = |mut station: StationClient<Line>| {
            let request = request.clone();
            async move { station.route_add(request).await }
        };
        self.station(call).await.map(drop)
    }

    pub async fn route_remove(&self, route: RouteRemove) -> Result<(), Error> {
        let request = v1::RouteRemoveRequest::from(route);
        let call = |mut station: StationClient<Line>| {
            let request = request.clone();
            async move { station.route_remove(request).await }
        };
        self.station(call).await.map(drop)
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
