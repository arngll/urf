// SPDX-License-Identifier: ISC

use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
pub use urf_protocol::seq::SequenceNumbers;

use super::link::Port;
use super::wire::{
    Bounded, Local, Malformed, OptionRefused, ResetRefused, Setting, Settings, State, duration,
    length, moment, octet, optional, required, span,
};
use crate::rose::codec::packet::{INTERRUPT_DATA_MOST, InterruptData};
use crate::station;
use crate::{ax25, netrom, rose, time};

pub trait Value: Clone + fmt::Debug + PartialEq + Send + Sync + 'static {}

impl<T: Clone + fmt::Debug + PartialEq + Send + Sync + 'static> Value for T {}

pub trait Protocol: Value + Copy {
    type Name: Value;
    type Packet: Value;
    type Setting: Setting;
    type Source: Value + Copy;
    type Dial: Value;
    type Progress: Value;
    type Caller: Value;
    type Established: Value;
    type NotConnected: Value;
    type Ended: Value;
    type Lost: Value;
    type Reset: Value;
    type Clear: Value;
    type Under: Value;
    type Qualified: Value;
    type Drops: Value;
    type Through: Value;
    type Interrupt: Value;
    type Interrupted: Value;
    type CallStatus: Value + Copy;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Never {}

impl fmt::Display for Never {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ax25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Netrom;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rose;

impl Protocol for Ax25 {
    type Name = ax25::wire::Name;
    type Packet = ax25::wire::Received;
    type Setting = ax25::wire::Setting;
    type Source = station::Id;
    type Dial = ax25::wire::Dial;
    type Progress = ax25::wire::Progress;
    type Caller = ax25::wire::Caller;
    type Established = ax25::wire::Established;
    type NotConnected = ax25::wire::NotConnected;
    type Ended = ax25::wire::Ended;
    type Lost = ax25::wire::Lost;
    type Reset = ax25::wire::Restarted;
    type Drops = u64;
    type Through = Never;
    type Clear = Never;
    type Under = ax25::wire::Under;
    type Qualified = Never;
    type Interrupt = Never;
    type Interrupted = Never;
    type CallStatus = ax25::wire::CallStatus;
}

impl Protocol for Netrom {
    type Name = netrom::wire::Name;
    type Packet = netrom::wire::Received;
    type Setting = netrom::wire::Setting;
    type Source = station::Id;
    type Dial = netrom::wire::Dial;
    type Progress = netrom::wire::Progress;
    type Caller = netrom::wire::Caller;
    type Established = netrom::wire::Established;
    type NotConnected = netrom::wire::NotConnected;
    type Ended = netrom::wire::Ended;
    type Lost = netrom::wire::Lost;
    type Reset = Never;
    type Drops = Never;
    type Through = ax25::wire::NeighborLinked;
    type Clear = Never;
    type Under = Never;
    type Qualified = Never;
    type Interrupt = Never;
    type Interrupted = Never;
    type CallStatus = netrom::wire::CallStatus;
}

impl Protocol for Rose {
    type Name = rose::wire::Name;
    type Packet = Never;
    type Setting = rose::wire::Setting;
    type Source = rose::wire::Station;
    type Dial = rose::wire::Dial;
    type Progress = rose::wire::Progress;
    type Caller = rose::wire::Caller;
    type Established = rose::wire::Established;
    type NotConnected = rose::wire::Cleared;
    type Ended = rose::wire::Cleared;
    type Lost = rose::wire::Lost;
    type Reset = rose::wire::Cause;
    type Drops = Never;
    type Through = Never;
    type Clear = rose::wire::Cause;
    type Under = Never;
    type Qualified = Bytes;
    type Interrupt = InterruptData;
    type Interrupted = Result<(), rose::wire::InterruptRefused>;
    type CallStatus = rose::wire::CallStatus;
}

macro_rules! descriptors {
    ($($kind:ident),+ $(,)?) => {$(
        #[derive(Clone, PartialEq, Eq, Hash)]
        pub struct $kind<P>(Bytes, PhantomData<P>);

        impl<P> $kind<P> {
            pub fn new(descriptor: Bytes) -> Self {
                Self(descriptor, PhantomData)
            }

            pub fn into_bytes(self) -> Bytes {
                self.0
            }
        }

        impl<P> AsRef<[u8]> for $kind<P> {
            fn as_ref(&self) -> &[u8] {
                &self.0
            }
        }

        impl<P> fmt::Debug for $kind<P> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(stringify!($kind))
            }
        }
    )+};
}

descriptors!(Endpoint, Dialed, Ringing, Circuit);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause<T> {
    Local(Local),
    Protocol(T),
}

impl<T: fmt::Display> fmt::Display for Cause<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(local) => local.fmt(f),
            Self::Protocol(cause) => cause.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bind<P: Protocol> {
    pub name: P::Name,
    pub backlog: Option<Bounded<1, 1024>>,
    pub answer_time: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bound<P: Protocol> {
    pub endpoint: Endpoint<P>,
    pub number: u64,
    pub backlog: u32,
    pub answer_time: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ring<P: Protocol> {
    pub ringing: Ringing<P>,
    pub number: u64,
    pub caller: P::Caller,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ListenEvent<P: Protocol> {
    Dropped(u64),
    PortChanged(Port),
    Received(P::Packet),
    Ring(Ring<P>),
    Unanswered(Ringing<P>),
    Abandoned(Ringing<P>, Cause<P::Ended>),
    Refused(P::Caller),
    Handed(Ringing<P>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum HandedCall {
    Ax25(Ring<Ax25>),
    Netrom(Ring<Netrom>),
    Rose(Ring<Rose>),
}

impl TryFrom<v1::HandedCall> for HandedCall {
    type Error = Malformed;

    fn try_from(handed: v1::HandedCall) -> Result<Self, Malformed> {
        use v1::handed_call::Ring as R;
        Ok(match handed.ring.ok_or_else(|| Malformed::absent("ring"))? {
            R::Ax25(ring) => Self::Ax25(required(Some(ring), "ax25")?),
            R::Netrom(ring) => Self::Netrom(required(Some(ring), "netrom")?),
            R::Rose(ring) => Self::Rose(required(Some(ring), "rose")?),
        })
    }
}

impl From<HandedCall> for v1::HandedCall {
    fn from(handed: HandedCall) -> Self {
        use v1::handed_call::Ring as R;
        let ring = match handed {
            HandedCall::Ax25(ring) => R::Ax25(ring.into()),
            HandedCall::Netrom(ring) => R::Netrom(ring.into()),
            HandedCall::Rose(ring) => R::Rose(ring.into()),
        };
        Self { ring: Some(ring) }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Answer<P: Protocol> {
    pub ringing: Ringing<P>,
    pub options: Settings<P::Setting>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Connected<P: Protocol> {
    pub circuit: Circuit<P>,
    pub number: u64,
    pub established: P::Established,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome<P: Protocol> {
    Connected(Connected<P>),
    Failed(Cause<P::NotConnected>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Call<P> {
    Ringing(Ringing<P>),
    Dialed(Dialed<P>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reject<P: Protocol> {
    pub call: Call<P>,
    pub clear: Option<P::Clear>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectRequest<P: Protocol> {
    pub endpoint: Endpoint<P>,
    pub dial: P::Dial,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectEvent<P: Protocol> {
    Dialing { dialed: Dialed<P>, number: u64 },
    Progress(P::Progress),
    Outcome(Outcome<P>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attach<P> {
    pub circuit: Circuit<P>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Abort<P: Protocol> {
    pub circuit: Circuit<P>,
    pub clear: Option<P::Clear>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Control<P: Protocol> {
    Set(P::Setting),
    Get(<P::Setting as Setting>::Name),
    Disconnect(Option<P::Clear>),
    Interrupt(P::Interrupt),
    Reset(Option<P::Clear>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttachRequest<P: Protocol> {
    Attach(Attach<P>),
    Data(Bytes),
    Under(P::Under),
    Qualified(P::Qualified),
    Control(Control<P>),
    Flush,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unfit {
    #[error(transparent)]
    Malformed(#[from] Malformed),
    #[error("{0}")]
    OutOfRange(Malformed),
}

impl Unfit {
    fn within(self, outer: &str) -> Self {
        match self {
            Self::Malformed(malformed) => Self::Malformed(malformed.within(outer)),
            Self::OutOfRange(malformed) => Self::OutOfRange(malformed.within(outer)),
        }
    }
}

fn option_name<N: TryFrom<i32> + Default + PartialEq>(name: i32) -> Option<N> {
    N::try_from(name).ok().filter(|name| *name != N::default())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response<P: Protocol> {
    Option(P::Setting),
    Refused(OptionRefused),
    Disconnecting,
    Interrupted(P::Interrupted),
    Reset(Result<(), ResetRefused>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttachEvent<P: Protocol> {
    Data(Bytes),
    Under(P::Under),
    Qualified(P::Qualified),
    Response(Response<P>),
    Reset(P::Reset),
    Lost(P::Lost),
    Dropped(P::Drops),
    Through(P::Through),
    Closed(Cause<P::Ended>),
    Interrupt(P::Interrupt),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offered<P: Protocol> {
    pub largest_packet: u32,
    pub live_options: Vec<<P::Setting as Setting>::Name>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EndpointStatus<P: Protocol> {
    pub number: u64,
    pub endpoint: Option<Endpoint<P>>,
    pub name: P::Name,
    pub backlog: u32,
    pub answer_time: Duration,
    pub ringing: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DialedStatus<P: Protocol> {
    pub number: u64,
    pub dialed: Option<Dialed<P>>,
    pub source: P::Source,
    pub dial: P::Dial,
    pub since: jiff::Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RingingStatus<P: Protocol> {
    pub number: u64,
    pub ringing: Option<Ringing<P>>,
    pub caller: P::Caller,
    pub since: jiff::Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CircuitStatus<P: Protocol> {
    pub number: u64,
    pub circuit: Option<Circuit<P>>,
    pub inbound: bool,
    pub attached: bool,
    pub state: State,
    pub since: jiff::Timestamp,
    pub established: P::Established,
    pub figures: Figures,
    pub call: Option<P::CallStatus>,
    pub ended: Option<Cause<P::Ended>>,
    pub effective_packet_size: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Figures {
    pub packets_sent: u64,
    pub packets_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub frames_sent: u64,
    pub frames_received: u64,
    pub retransmissions: u64,
    pub rejects: u64,
    pub round_trip: Option<Duration>,
    pub window: u32,
    pub unsent: u32,
    pub unacknowledged: u32,
    pub since_heard: Duration,
    pub sequence: SequenceNumbers,
    pub resets: u64,
}

fn sequence_numbers(figures: &v1::Figures) -> Result<SequenceNumbers, Malformed> {
    Ok(SequenceNumbers {
        send: octet("send_sequence", figures.send_sequence)?,
        receive: octet("receive_sequence", figures.receive_sequence)?,
        acknowledged: octet("acknowledged_sequence", figures.acknowledged_sequence)?,
    })
}

impl TryFrom<v1::Figures> for Figures {
    type Error = Malformed;

    fn try_from(figures: v1::Figures) -> Result<Self, Malformed> {
        let sequence = sequence_numbers(&figures)?;
        Ok(Self {
            packets_sent: figures.packets_sent,
            packets_received: figures.packets_received,
            bytes_sent: figures.bytes_sent,
            bytes_received: figures.bytes_received,
            frames_sent: figures.frames_sent,
            frames_received: figures.frames_received,
            retransmissions: figures.retransmissions,
            rejects: figures.rejects,
            round_trip: figures
                .round_trip
                .map(|trip| length("round_trip", Some(trip)))
                .transpose()?,
            window: figures.window,
            unsent: figures.unsent,
            unacknowledged: figures.unacknowledged,
            since_heard: length("since_heard", figures.since_heard)?,
            sequence,
            resets: figures.resets,
        })
    }
}

impl From<Figures> for v1::Figures {
    fn from(figures: Figures) -> Self {
        Self {
            packets_sent: figures.packets_sent,
            packets_received: figures.packets_received,
            bytes_sent: figures.bytes_sent,
            bytes_received: figures.bytes_received,
            frames_sent: figures.frames_sent,
            frames_received: figures.frames_received,
            retransmissions: figures.retransmissions,
            rejects: figures.rejects,
            round_trip: figures.round_trip.map(span),
            window: figures.window,
            unsent: figures.unsent,
            unacknowledged: figures.unacknowledged,
            since_heard: Some(span(figures.since_heard)),
            send_sequence: figures.sequence.send.into(),
            receive_sequence: figures.sequence.receive.into(),
            acknowledged_sequence: figures.sequence.acknowledged.into(),
            resets: figures.resets,
        }
    }
}

macro_rules! both_ways {
    ($name:ident = $message:ty, $error:ty, |$read:ident| $parse:expr, |$made:ident| $write:expr) => {
        impl TryFrom<$message> for $name {
            type Error = $error;

            fn try_from($read: $message) -> Result<Self, $error> {
                $parse
            }
        }

        impl From<$name> for $message {
            fn from($made: $name) -> Self {
                $write
            }
        }
    };
    ($name:ident<$P:ident> = $message:ty, $error:ty,
     |$read:ident| $parse:expr, |$made:ident| $write:expr) => {
        impl TryFrom<$message> for $name<$P> {
            type Error = $error;

            fn try_from($read: $message) -> Result<Self, $error> {
                $parse
            }
        }

        impl From<$name<$P>> for $message {
            fn from($made: $name<$P>) -> Self {
                $write
            }
        }
    };
}

macro_rules! descriptor_messages {
    ($P:ident = $wire:ident: $($kind:ident),+) => {$(
        both_ways!($kind<$P> = v1::$wire::$kind, Malformed,
            |m| {
                if m.descriptor.is_empty() {
                    return Err(Malformed::absent("descriptor"));
                }
                Ok(Self::new(m.descriptor))
            },
            |d| Self { descriptor: d.into_bytes() });
    )+};
}

macro_rules! cause_messages {
    ($P:ident = $wire:ident :: $Arm:ident: $($kind:ident in $module:ident),+) => {$(
        impl From<Cause<<$P as Protocol>::$kind>> for v1::$wire::$module::Cause {
            fn from(cause: Cause<<$P as Protocol>::$kind>) -> Self {
                match cause {
                    Cause::Local(local) => Self::Local(local.into()),
                    Cause::Protocol(cause) => Self::$Arm(cause.into()),
                }
            }
        }

        impl TryFrom<v1::$wire::$module::Cause> for Cause<<$P as Protocol>::$kind> {
            type Error = Malformed;

            fn try_from(cause: v1::$wire::$module::Cause) -> Result<Self, Malformed> {
                use v1::$wire::$module::Cause as C;
                Ok(match cause {
                    C::Local(local) => Self::Local(Local::from(local.reason)),
                    C::$Arm(cause) => Self::Protocol(required(Some(cause), stringify!($wire))?),
                })
            }
        }
    )+};
}

macro_rules! calls {
    ($P:ident = $wire:ident :: $Arm:ident {
        received: { $($rin:pat => $rine:expr)? } $rout:pat => $route:expr;
        data: $bin:pat => $bine:expr; $bout:pat => $boute:expr;
        under: $uout:pat => $uoute:expr;
        under_event: $wout:pat => $woute:expr;
        qualified: { $($qin:pat => $qine:expr)? } $qout:pat => $qoute:expr;
        qualified_event: { $($ein:pat => $eine:expr)? } $eout:pat => $eoute:expr;
        reset: { $($sin:pat => $sine:expr)? } $sout:pat => $soute:expr;
        dropped: { $($din:pat => $dine:expr)? } $dout:pat => $doute:expr;
        through: { $($tin:pat => $tine:expr)? } $tout:pat => $toute:expr;
        clear: $cin:pat => $cine:expr; $cout:pat => { $($coute:tt)* };
        reset_request: $xin:pat => $xine:expr; $xout:pat => { $($xoute:tt)* };
        interrupt: { $($iin:pat => $iine:expr)? } $iout:pat => $ioute:expr;
        interrupted: { $($ain:pat => $aine:expr),* } $aout:pat => $aoute:expr;
        interrupt_event: { $($vin:pat => $vine:expr)? } $vout:pat => $voute:expr;
    }) => {
        descriptor_messages!($P = $wire: Endpoint, Dialed, Ringing, Circuit);

        cause_messages!($P = $wire::$Arm:
            Ended in abandoned,
            Ended in closed,
            NotConnected in failed
        );

        both_ways!(Bind<$P> = v1::$wire::Bind, Malformed,
            |m| Ok(Self {
                name: required(m.name, "name")?,
                backlog: m.backlog.map(|n| Bounded::parse("backlog", n)).transpose()?,
                answer_time: m
                    .answer_time
                    .map(|t| duration("answer_time", t, Duration::ZERO..=Duration::MAX))
                    .transpose()?,
            }),
            |bind| Self {
                name: Some(bind.name.into()),
                backlog: bind.backlog.map(Into::into),
                answer_time: bind.answer_time.map(span),
            });

        both_ways!(Bound<$P> = v1::$wire::Bound, Malformed,
            |m| Ok(Self {
                endpoint: required(m.endpoint, "endpoint")?,
                number: m.number,
                backlog: m.backlog,
                answer_time: length("answer_time", m.answer_time)?,
            }),
            |bound| Self {
                endpoint: Some(bound.endpoint.into()),
                number: bound.number,
                backlog: bound.backlog,
                answer_time: Some(span(bound.answer_time)),
            });

        both_ways!(Ring<$P> = v1::$wire::Ring, Malformed,
            |m| Ok(Self {
                ringing: required(m.ringing, "ringing")?,
                number: m.number,
                caller: required(m.caller, "caller")?,
            }),
            |ring| Self {
                ringing: Some(ring.ringing.into()),
                number: ring.number,
                caller: Some(ring.caller.into()),
            });

        both_ways!(ListenEvent<$P> = v1::$wire::ListenEvent, Malformed,
            |m| {
                use v1::$wire::listen_event::Event as E;
                Ok(match m.event.ok_or_else(|| Malformed::absent("event"))? {
                    E::Dropped(dropped) => Self::Dropped(dropped.count),
                    E::PortChanged(port) => {
                        Self::PortChanged(required(Some(port), "port_changed")?)
                    }
                    $($rin => $rine,)?
                    E::Ring(ring) => Self::Ring(required(Some(ring), "ring")?),
                    E::Unanswered(call) => {
                        Self::Unanswered(required(call.ringing, "unanswered.ringing")?)
                    }
                    E::Abandoned(call) => Self::Abandoned(
                        required(call.ringing, "abandoned.ringing")?,
                        required(call.cause, "abandoned.cause")?,
                    ),
                    E::Refused(call) => Self::Refused(required(call.caller, "refused.caller")?),
                    E::Handed(call) => Self::Handed(required(call.ringing, "handed.ringing")?),
                })
            },
            |event| {
                use v1::$wire::listen_event::Event as E;
                let event = match event {
                    ListenEvent::Dropped(count) => E::Dropped(v1::Dropped { count }),
                    ListenEvent::PortChanged(port) => E::PortChanged(port.into()),
                    ListenEvent::Received($rout) => $route,
                    ListenEvent::Ring(ring) => E::Ring(ring.into()),
                    ListenEvent::Unanswered(ringing) => {
                        E::Unanswered(v1::$wire::Unanswered { ringing: Some(ringing.into()) })
                    }
                    ListenEvent::Abandoned(ringing, cause) => E::Abandoned(v1::$wire::Abandoned {
                        ringing: Some(ringing.into()),
                        cause: Some(cause.into()),
                    }),
                    ListenEvent::Refused(caller) => {
                        E::Refused(v1::$wire::Refused { caller: Some(caller.into()) })
                    }
                    ListenEvent::Handed(ringing) => {
                        E::Handed(v1::$wire::Handed { ringing: Some(ringing.into()) })
                    }
                };
                Self { event: Some(event) }
            });

        both_ways!(Answer<$P> = v1::$wire::Answer, Malformed,
            |m| Ok(Self {
                ringing: required(m.ringing, "ringing")?,
                options: Settings::parse("options", m.options)?,
            }),
            |answer| Self {
                ringing: Some(answer.ringing.into()),
                options: answer.options.wire(),
            });

        both_ways!(Connected<$P> = v1::$wire::Connected, Malformed,
            |m| Ok(Self {
                circuit: required(m.circuit, "circuit")?,
                number: m.number,
                established: required(m.established, "established")?,
            }),
            |connected| Self {
                circuit: Some(connected.circuit.into()),
                number: connected.number,
                established: Some(connected.established.into()),
            });

        both_ways!(Outcome<$P> = v1::$wire::Answered, Malformed,
            |m| {
                use v1::$wire::answered::Outcome as O;
                Ok(match m.outcome.ok_or_else(|| Malformed::absent("outcome"))? {
                    O::Connected(connected) => {
                        Self::Connected(required(Some(*connected), "connected")?)
                    }
                    O::Failed(failed) => Self::Failed(required(failed.cause, "failed.cause")?),
                })
            },
            |outcome| {
                use v1::$wire::answered::Outcome as O;
                let outcome = match outcome {
                    Outcome::Connected(connected) => O::Connected(Box::new(connected.into())),
                    Outcome::Failed(cause) => {
                        O::Failed(v1::$wire::Failed { cause: Some(cause.into()) })
                    }
                };
                Self { outcome: Some(outcome) }
            });

        both_ways!(Reject<$P> = v1::$wire::Reject, Malformed,
            |m| {
                use v1::$wire::reject::Call as C;
                let mut m = m;
                let call = match m.call.take().ok_or_else(|| Malformed::absent("call"))? {
                    C::Ringing(ringing) => Call::Ringing(required(Some(ringing), "ringing")?),
                    C::Dialed(dialed) => Call::Dialed(required(Some(dialed), "dialed")?),
                };
                let $cin = m;
                Ok(Self { call, clear: $cine })
            },
            |reject| {
                use v1::$wire::reject::Call as C;
                let call = match reject.call {
                    Call::Ringing(ringing) => C::Ringing(ringing.into()),
                    Call::Dialed(dialed) => C::Dialed(dialed.into()),
                };
                let $cout = reject.clear;
                Self { call: Some(call), $($coute)* }
            });

        both_ways!(ConnectRequest<$P> = v1::$wire::ConnectRequest, Malformed,
            |m| Ok(Self {
                endpoint: required(m.endpoint, "endpoint")?,
                dial: required(m.dial, "dial")?,
            }),
            |request| Self {
                endpoint: Some(request.endpoint.into()),
                dial: Some(request.dial.into()),
            });

        both_ways!(ConnectEvent<$P> = v1::$wire::ConnectEvent, Malformed,
            |m| {
                use v1::$wire::connect_event::Event as E;
                Ok(match m.event.ok_or_else(|| Malformed::absent("event"))? {
                    E::Dialing(dialing) => Self::Dialing {
                        dialed: required(dialing.dialed, "dialing.dialed")?,
                        number: dialing.number,
                    },
                    E::Progress(progress) => Self::Progress(required(Some(progress), "progress")?),
                    E::Connected(connected) => {
                        Self::Outcome(Outcome::Connected(required(Some(connected), "connected")?))
                    }
                    E::Failed(failed) => {
                        Self::Outcome(Outcome::Failed(required(failed.cause, "failed.cause")?))
                    }
                })
            },
            |event| {
                use v1::$wire::connect_event::Event as E;
                let event = match event {
                    ConnectEvent::Dialing { dialed, number } => {
                        E::Dialing(v1::$wire::Dialing { dialed: Some(dialed.into()), number })
                    }
                    ConnectEvent::Progress(progress) => E::Progress(progress.into()),
                    ConnectEvent::Outcome(Outcome::Connected(connected)) => {
                        E::Connected(connected.into())
                    }
                    ConnectEvent::Outcome(Outcome::Failed(cause)) => {
                        E::Failed(v1::$wire::Failed { cause: Some(cause.into()) })
                    }
                };
                Self { event: Some(event) }
            });

        both_ways!(Control<$P> = v1::$wire::Control, Unfit,
            |m| {
                use v1::$wire::control::Request as R;
                Ok(match m.request.ok_or_else(|| Malformed::absent("request"))? {
                    R::SetOption(option) if option.value.is_none() => {
                        return Err(Malformed::absent("set_option.value").into());
                    }
                    R::SetOption(option) => Self::Set(
                        required(Some(option), "set_option").map_err(Unfit::OutOfRange)?,
                    ),
                    R::GetOption(name) => Self::Get(
                        option_name(name)
                            .ok_or_else(|| Malformed::new("get_option", "names no option"))?,
                    ),
                    R::Disconnect($cin) => {
                        Self::Disconnect($cine)
                    }
                    $($iin => $iine,)?
                    R::Reset($xin) => Self::Reset($xine),
                })
            },
            |control| {
                use v1::$wire::control::Request as R;
                let request = match control {
                    Control::Set(setting) => R::SetOption(setting.into()),
                    Control::Get(name) => R::GetOption(name.into()),
                    Control::Disconnect($cout) => {
                        R::Disconnect(v1::$wire::Disconnect { $($coute)* })
                    }
                    Control::Interrupt($iout) => $ioute,
                    Control::Reset($xout) => R::Reset(v1::$wire::ResetRequest { $($xoute)* }),
                };
                Self { request: Some(request) }
            });

        both_ways!(Attach<$P> = v1::$wire::Attach, Malformed,
            |m| Ok(Self { circuit: required(m.circuit, "circuit")? }),
            |attach| Self { circuit: Some(attach.circuit.into()) });

        both_ways!(Abort<$P> = v1::$wire::Abort, Malformed,
            |m| {
                let mut m = m;
                let circuit = required(m.circuit.take(), "circuit")?;
                let $cin = m;
                Ok(Self { circuit, clear: $cine })
            },
            |abort| {
                let circuit = Some(abort.circuit.into());
                let $cout = abort.clear;
                Self { circuit, $($coute)* }
            });

        both_ways!(AttachRequest<$P> = v1::$wire::AttachRequest, Unfit,
            |m| {
                use v1::$wire::attach_request::Message as M;
                Ok(match m.message.ok_or_else(|| Malformed::absent("message"))? {
                    M::Attach(attach) => Self::Attach(required(Some(attach), "attach")?),
                    M::Data($bin) => $bine,
                    $($qin => $qine,)?
                    M::Control(control) => Self::Control(
                        Control::try_from(control).map_err(|unfit| unfit.within("control"))?,
                    ),
                    M::Flush(_) => Self::Flush,
                })
            },
            |request| {
                use v1::$wire::attach_request::Message as M;
                let message = match request {
                    AttachRequest::Attach(attach) => M::Attach(attach.into()),
                    AttachRequest::Data($bout) => M::Data($boute),
                    AttachRequest::Under($uout) => $uoute,
                    AttachRequest::Qualified($qout) => $qoute,
                    AttachRequest::Control(control) => M::Control(control.into()),
                    AttachRequest::Flush => M::Flush(v1::$wire::Flush {}),
                };
                Self { message: Some(message) }
            });

        both_ways!(Response<$P> = v1::$wire::ControlResponse, Malformed,
            |m| {
                use v1::$wire::control_response::Response as R;
                Ok(match m.response.ok_or_else(|| Malformed::absent("response"))? {
                    R::Option(option) => Self::Option(required(Some(option), "option")?),
                    R::Refused(refused) => Self::Refused(OptionRefused::from(refused.reason)),
                    R::Disconnecting(_) => Self::Disconnecting,
                    $($ain => $aine,)*
                    R::Resetting(_) => Self::Reset(Ok(())),
                    R::ResetRefused(refused) => Self::Reset(Err(refused.try_into()?)),
                })
            },
            |response| {
                use v1::$wire::control_response::Response as R;
                let response = match response {
                    Response::Option(setting) => R::Option(setting.into()),
                    Response::Refused(refused) => R::Refused(refused.into()),
                    Response::Disconnecting => R::Disconnecting(v1::$wire::Disconnecting {}),
                    Response::Interrupted($aout) => $aoute,
                    Response::Reset(Ok(())) => R::Resetting(v1::Resetting {}),
                    Response::Reset(Err(refused)) => R::ResetRefused(refused.into()),
                };
                Self { response: Some(response) }
            });

        both_ways!(AttachEvent<$P> = v1::$wire::AttachEvent, Malformed,
            |m| {
                use v1::$wire::attach_event::Event as E;
                Ok(match m.event.ok_or_else(|| Malformed::absent("event"))? {
                    E::Data($bin) => $bine,
                    $($ein => $eine,)?
                    E::Response(response) => Self::Response(required(Some(response), "response")?),
                    $($sin => $sine,)?
                    $($din => $dine,)?
                    $($tin => $tine,)?
                    E::Loss(loss) => Self::Lost(required(loss.cause, "loss.cause")?),
                    E::Closed(closed) => Self::Closed(required(closed.cause, "closed.cause")?),
                    $($vin => $vine,)?
                })
            },
            |event| {
                use v1::$wire::attach_event::Event as E;
                let event = match event {
                    AttachEvent::Data($bout) => E::Data($boute),
                    AttachEvent::Under($wout) => $woute,
                    AttachEvent::Qualified($eout) => $eoute,
                    AttachEvent::Response(response) => E::Response(response.into()),
                    $sout => $soute,
                    $dout => $doute,
                    $tout => $toute,
                    AttachEvent::Lost(cause) => {
                        E::Loss(v1::$wire::Loss { cause: Some(cause.into()) })
                    }
                    AttachEvent::Closed(cause) => {
                        E::Closed(v1::$wire::Closed { cause: Some(cause.into()) })
                    }
                    AttachEvent::Interrupt($vout) => $voute,
                };
                Self { event: Some(event) }
            });

        both_ways!(Offered<$P> = v1::$wire::Offered, Malformed,
            |m| Ok(Self {
                largest_packet: m.largest_packet,
                live_options: m.live_options.into_iter().filter_map(option_name).collect(),
            }),
            |offered| Self {
                largest_packet: offered.largest_packet,
                live_options: offered.live_options.into_iter().map(i32::from).collect(),
            });

        both_ways!(EndpointStatus<$P> = v1::$wire::EndpointStatus, Malformed,
            |m| Ok(Self {
                number: m.number,
                endpoint: optional(m.endpoint, "endpoint")?,
                name: required(m.name, "name")?,
                backlog: m.backlog,
                answer_time: length("answer_time", m.answer_time)?,
                ringing: m.ringing,
            }),
            |status| Self {
                number: status.number,
                endpoint: status.endpoint.map(Into::into),
                name: Some(status.name.into()),
                backlog: status.backlog,
                answer_time: Some(span(status.answer_time)),
                ringing: status.ringing,
            });

        both_ways!(DialedStatus<$P> = v1::$wire::DialedStatus, Malformed,
            |m| Ok(Self {
                number: m.number,
                dialed: optional(m.dialed, "dialed")?,
                source: required(m.source, "source")?,
                dial: required(m.dial, "dial")?,
                since: moment("since", m.since)?,
            }),
            |status| Self {
                number: status.number,
                dialed: status.dialed.map(Into::into),
                source: Some(status.source.into()),
                dial: Some(status.dial.into()),
                since: Some(time::wire_timestamp(status.since)),
            });

        both_ways!(RingingStatus<$P> = v1::$wire::RingingStatus, Malformed,
            |m| Ok(Self {
                number: m.number,
                ringing: optional(m.ringing, "ringing")?,
                caller: required(m.caller, "caller")?,
                since: moment("since", m.since)?,
            }),
            |status| Self {
                number: status.number,
                ringing: status.ringing.map(Into::into),
                caller: Some(status.caller.into()),
                since: Some(time::wire_timestamp(status.since)),
            });

        both_ways!(CircuitStatus<$P> = v1::$wire::CircuitStatus, Malformed,
            |m| Ok(Self {
                number: m.number,
                circuit: optional(m.circuit, "circuit")?,
                inbound: m.inbound,
                attached: m.attached,
                state: State::from(m.state),
                since: moment("since", m.since)?,
                established: required(m.established, "established")?,
                figures: required(m.figures, "figures")?,
                call: optional(m.call, "call")?,
                ended: m.ended.map(|closed| required(closed.cause, "ended.cause")).transpose()?,
                effective_packet_size: m.effective_packet_size,
            }),
            |status| Self {
                number: status.number,
                circuit: status.circuit.map(Into::into),
                inbound: status.inbound,
                attached: status.attached,
                state: status.state.into(),
                since: Some(time::wire_timestamp(status.since)),
                established: Some(status.established.into()),
                figures: Some(status.figures.into()),
                call: status.call.map(Into::into),
                ended: status.ended.map(|cause| v1::$wire::Closed { cause: Some(cause.into()) }),
                effective_packet_size: status.effective_packet_size,
            });
    };
}

calls!(Ax25 = ax25::Ax25 {
    received: { E::Received(packet) => Self::Received(required(Some(packet), "received")?) }
        packet => E::Received(packet.into());
    data: packet => match packet.pid {
        Some(pid) => Self::Under(ax25::wire::Under { pid: octet("data.pid", pid)?, data: packet.data }),
        None => Self::Data(packet.data),
    };
        data => v1::ax25::Data { data, pid: None };
    under: packet => M::Data(packet.into());
    under_event: packet => E::Data(packet.into());
    qualified: {} never => match never {};
    qualified_event: {} never => match never {};
    reset: { E::Reset(reset) => Self::Reset(required(reset.cause, "reset.cause")?) }
        AttachEvent::Reset(cause) => E::Reset(v1::ax25::Reset { cause: Some(cause.into()) });
    dropped: { E::Dropped(dropped) => Self::Dropped(dropped.count) }
        AttachEvent::Dropped(count) => E::Dropped(v1::Dropped { count });
    through: {} AttachEvent::Through(never) => match never {};
    clear: _ => None; _ => {};
    reset_request: _ => None; _ => {};
    interrupt: {} never => match never {};
    interrupted: {} never => match never {};
    interrupt_event: {} never => match never {};
});

calls!(Netrom = netrom::Netrom {
    received: { E::Received(packet) => Self::Received(required(Some(packet), "received")?) }
        packet => E::Received(packet.into());
    data: data => Self::Data(data); data => data;
    under: never => match never {};
    under_event: never => match never {};
    qualified: {} never => match never {};
    qualified_event: {} never => match never {};
    reset: {} AttachEvent::Reset(never) => match never {};
    dropped: {} AttachEvent::Dropped(never) => match never {};
    through: { E::Through(through) => Self::Through(required(Some(through), "through")?) }
        AttachEvent::Through(through) => E::Through(through.into());
    clear: _ => None; _ => {};
    reset_request: _ => None; _ => {};
    interrupt: {} never => match never {};
    interrupted: {} never => match never {};
    interrupt_event: {} never => match never {};
});

calls!(Rose = rose::Rose {
    received: {} never => match never {};
    data: data => Self::Data(data); data => data;
    under: never => match never {};
    under_event: never => match never {};
    qualified: { M::Qualified(data) => Self::Qualified(data) } data => M::Qualified(data);
    qualified_event: { E::Qualified(data) => Self::Qualified(data) } data => E::Qualified(data);
    reset: { E::Reset(reset) => Self::Reset(required(reset.cause, "reset.cause")?) }
        AttachEvent::Reset(cause) => E::Reset(v1::rose::Reset { cause: Some(cause.into()) });
    dropped: {} AttachEvent::Dropped(never) => match never {};
    through: {} AttachEvent::Through(never) => match never {};
    clear: m => optional(m.clear, "clear")?; clear => { clear: clear.map(Into::into) };
    reset_request: m => reset_asked(m)?; why => {
        cause: why.map(|why| why.cause.into()), diagnostic: why.map(|why| why.diagnostic.into())
    };
    interrupt: { R::Interrupt(data) => Self::Interrupt(interrupt_data("interrupt", data)?) }
        data => R::Interrupt(data.into());
    interrupted: {
        R::Interrupting(_) => Self::Interrupted(Ok(())),
        R::InterruptRefused(refused) => Self::Interrupted(Err(refused.try_into()?))
    }
        answer => match answer {
            Ok(()) => R::Interrupting(v1::rose::Interrupting {}),
            Err(refused) => R::InterruptRefused(refused.into()),
        };
    interrupt_event: { E::Interrupt(data) => Self::Interrupt(interrupt_data("interrupt", data)?) }
        data => E::Interrupt(data.into());
});

fn reset_asked(asked: v1::rose::ResetRequest) -> Result<Option<rose::wire::Cause>, Malformed> {
    let v1::rose::ResetRequest { cause, diagnostic } = asked;
    if cause.or(diagnostic).is_none() {
        return Ok(None);
    }
    let clear = v1::rose::Clear {
        cause: cause.unwrap_or_default(),
        diagnostic: diagnostic.unwrap_or_default(),
    };
    clear.try_into().map(Some).map_err(|why: Malformed| why.within("reset"))
}

fn interrupt_data(field: &str, data: Bytes) -> Result<InterruptData, Malformed> {
    let length = data.len();
    InterruptData::new(data).ok_or_else(|| {
        let most = INTERRUPT_DATA_MOST;
        Malformed::new(field, format!("{length} bytes is not one to {most} of interrupt data"))
    })
}
