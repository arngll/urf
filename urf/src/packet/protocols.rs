// SPDX-License-Identifier: ISC

use std::pin::Pin;

use packet_api::v1;
use packet_api::v1::arngll::arngll_client::ArngllClient;
use packet_api::v1::ax25::ax25_client::Ax25Client;
use packet_api::v1::netrom::netrom_client::NetromClient;
use packet_api::v1::rose::rose_client::RoseClient;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{Stream, StreamExt};
use tonic::metadata::BinaryMetadataValue;
use tonic::service::Interceptor;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::Channel;
use tonic::{Request, Response, Status, Streaming};

use super::Error;
use crate::packet::calls::{
    Abort, Answer, AttachEvent, AttachRequest, Ax25, Bind, Bound, Circuit, CircuitStatus,
    ConnectEvent, ConnectRequest, Endpoint, ListenEvent, Netrom, Outcome, Protocol, Reject,
    Ringing, Rose, Value,
};
use crate::packet::wire::{Malformed, Setting, Settings};
use crate::station::wire::{CLIENT_KEY, Client};
use crate::{arngll, ax25, netrom, rose};

#[derive(Clone)]
pub struct Named(Option<Client>);

impl Named {
    pub(super) fn new(client: Client) -> Self {
        Self(Some(client))
    }

    pub(super) const fn nobody() -> Self {
        Self(None)
    }
}

impl Interceptor for Named {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        if let Some(client) = &self.0 {
            let client = BinaryMetadataValue::from_bytes(client.as_ref());
            request.metadata_mut().insert_bin(CLIENT_KEY, client);
        }
        Ok(request)
    }
}

pub type Line = InterceptedService<Channel, Named>;

pub type Events<T> = Pin<Box<dyn Stream<Item = Result<T, Error>> + Send>>;

pub type Opened<T> = Result<Response<Events<T>>, Status>;

fn events<T, W>(reply: Response<Streaming<W>>) -> Response<Events<T>>
where
    T: TryFrom<W, Error = Malformed> + 'static,
    W: Send + 'static,
{
    reply.map(|stream| Box::pin(stream.map(|event| Ok(T::try_from(event?)?))) as Events<T>)
}

fn other(field: &str) -> Malformed {
    Malformed::new(field, "is another protocol's")
}

pub trait Binds: Value + Copy {
    type Bind: Value;
    type Bound: Value;
    type Descriptor: Value;
    type Event: Value;

    fn bind(asked: Self::Bind) -> v1::bind_request::Protocol;
    fn bound(bound: v1::bound::Protocol) -> Result<Self::Bound, Malformed>;
    fn descriptor(bound: Self::Bound) -> Self::Descriptor;
    fn close(endpoint: Self::Descriptor) -> v1::close_request::Endpoint;
    fn listen(
        line: Line,
        endpoint: Self::Descriptor,
    ) -> impl Future<Output = Opened<Self::Event>> + Send;
}

pub trait Calls:
    Protocol
    + Binds<
        Bind = Bind<Self>,
        Bound = Bound<Self>,
        Descriptor = Endpoint<Self>,
        Event = ListenEvent<Self>,
    >
{
    const PACLEN: <Self::Setting as Setting>::Name;

    fn largest_packet(established: &Self::Established) -> u32;
    fn options(dial: &Self::Dial) -> &Settings<Self::Setting>;
    fn under(packet: &Self::Under) -> &[u8];
    fn qualified(data: &Self::Qualified) -> &[u8];
    fn answer(answer: Answer<Self>) -> v1::answer_request::Protocol;
    fn answered(answered: v1::answer_reply::Protocol) -> Result<Outcome<Self>, Malformed>;
    fn reject(reject: Reject<Self>) -> v1::reject_request::Protocol;
    fn hand(ringing: Ringing<Self>) -> v1::hand_request::Ringing;
    fn abort(abort: Abort<Self>) -> v1::abort_request::Protocol;
    fn stat(circuit: Circuit<Self>) -> v1::circuit_stat_request::Circuit;
    fn status(status: v1::circuit_stat_reply::Protocol) -> Result<CircuitStatus<Self>, Malformed>;
    fn connect(
        line: Line,
        request: ConnectRequest<Self>,
    ) -> impl Future<Output = Opened<ConnectEvent<Self>>> + Send;
    fn attach(
        line: Line,
        written: mpsc::Receiver<AttachRequest<Self>>,
    ) -> impl Future<Output = Opened<AttachEvent<Self>>> + Send;
}

macro_rules! binds {
    ($($P:ty = $wire:ident::$Arm:ident by $Client:ident {
        $Bind:ty, $Bound:ty, $Descriptor:ty, $Event:ty
    })+) => {$(
        impl Binds for $P {
            type Bind = $Bind;
            type Bound = $Bound;
            type Descriptor = $Descriptor;
            type Event = $Event;

            fn bind(asked: $Bind) -> v1::bind_request::Protocol {
                v1::bind_request::Protocol::$Arm(asked.into())
            }

            fn bound(bound: v1::bound::Protocol) -> Result<$Bound, Malformed> {
                match bound {
                    v1::bound::Protocol::$Arm(bound) => bound.try_into(),
                    _ => Err(other("bound.protocol")),
                }
            }

            fn descriptor(bound: $Bound) -> $Descriptor {
                bound.endpoint
            }

            fn close(endpoint: $Descriptor) -> v1::close_request::Endpoint {
                v1::close_request::Endpoint::$Arm(endpoint.into())
            }

            async fn listen(line: Line, endpoint: $Descriptor) -> Opened<$Event> {
                let request = v1::$wire::ListenRequest { endpoint: Some(endpoint.into()) };
                Ok(events($Client::new(line).listen(request).await?))
            }
        }
    )+};
}

binds! {
    Ax25 = ax25::Ax25 by Ax25Client {
        Bind<Ax25>, Bound<Ax25>, Endpoint<Ax25>, ListenEvent<Ax25>
    }
    Netrom = netrom::Netrom by NetromClient {
        Bind<Netrom>, Bound<Netrom>, Endpoint<Netrom>, ListenEvent<Netrom>
    }
    Rose = rose::Rose by RoseClient {
        Bind<Rose>, Bound<Rose>, Endpoint<Rose>, ListenEvent<Rose>
    }
    arngll::wire::Arngll = arngll::Arngll by ArngllClient {
        arngll::wire::Bind, arngll::wire::Bound, Endpoint<arngll::wire::Arngll>, arngll::wire::ListenEvent
    }
}

macro_rules! calls {
    ($($P:ident = $wire:ident by $Client:ident {
        under: $packet:ident => $under:expr,
        qualified: $data:ident => $bytes:expr
    })+) => {$(
        impl Calls for $P {
            const PACLEN: $wire::wire::OptionName = $wire::wire::OptionName::Paclen;

            fn largest_packet(established: &$wire::wire::Established) -> u32 {
                established.largest_packet
            }

            fn options(dial: &$wire::wire::Dial) -> &Settings<$wire::wire::Setting> {
                &dial.options
            }

            fn under($packet: &<$P as Protocol>::Under) -> &[u8] {
                $under
            }

            fn qualified($data: &<$P as Protocol>::Qualified) -> &[u8] {
                $bytes
            }

            fn answer(answer: Answer<$P>) -> v1::answer_request::Protocol {
                v1::answer_request::Protocol::$P(answer.into())
            }

            fn answered(
                answered: v1::answer_reply::Protocol,
            ) -> Result<Outcome<$P>, Malformed> {
                match answered {
                    v1::answer_reply::Protocol::$P(answered) => answered.try_into(),
                    _ => Err(other("answered.protocol")),
                }
            }

            fn reject(reject: Reject<$P>) -> v1::reject_request::Protocol {
                v1::reject_request::Protocol::$P(reject.into())
            }

            fn hand(ringing: Ringing<$P>) -> v1::hand_request::Ringing {
                v1::hand_request::Ringing::$P(ringing.into())
            }

            fn abort(abort: Abort<$P>) -> v1::abort_request::Protocol {
                v1::abort_request::Protocol::$P(abort.into())
            }

            fn stat(circuit: Circuit<$P>) -> v1::circuit_stat_request::Circuit {
                v1::circuit_stat_request::Circuit::$P(circuit.into())
            }

            fn status(
                status: v1::circuit_stat_reply::Protocol,
            ) -> Result<CircuitStatus<$P>, Malformed> {
                match status {
                    v1::circuit_stat_reply::Protocol::$P(status) => status.try_into(),
                    _ => Err(other("circuit.protocol")),
                }
            }

            async fn connect(line: Line, request: ConnectRequest<$P>) -> Opened<ConnectEvent<$P>> {
                let request = v1::$wire::ConnectRequest::from(request);
                Ok(events($Client::new(line).connect(request).await?))
            }

            async fn attach(
                line: Line,
                written: mpsc::Receiver<AttachRequest<$P>>,
            ) -> Opened<AttachEvent<$P>> {
                let written = ReceiverStream::new(written).map(v1::$wire::AttachRequest::from);
                Ok(events($Client::new(line).attach(written).await?))
            }
        }
    )+};
}

calls! {
    Ax25 = ax25 by Ax25Client {
        under: packet => &packet.data,
        qualified: never => match *never {}
    }
    Netrom = netrom by NetromClient {
        under: never => match *never {},
        qualified: never => match *never {}
    }
    Rose = rose by RoseClient {
        under: never => match *never {},
        qualified: data => data
    }
}
