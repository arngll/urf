// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::pin::Pin;

use bytes::{Buf, Bytes};
use rax25_wire::{Monotonic, Reply};
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot};
use urf::packet::wire::Settings;
use urf::packet::{
    self, Calls, Circuit, Closed, Dialing, Error, Gone, NotConnected, Step, Unsent, Writer, calls,
};

use crate::linux::ax25::Control;
use crate::linux::proc::NeighborNumbers;
use crate::names::{self, Lease, Origin, Ring, Rings};
use crate::pair::{Cookie, End, Incoming, Inode, Received};
use crate::socket::{
    self, Answer, Ask, Asker, Asking, CallDecision, Command, ConnectOutcome, Connection,
    ControlReply, Controlled, Decision, Host, Place, Privilege, Reading, Reported, Ringing, Table,
    Written,
};
use crate::{linux, routes};

const WRITE_QUEUE: usize = 1;

pub(crate) struct Socket<S: Connection> {
    cookie: Cookie,
    inode: Inode,
    state: S,
    names: names::Handle<S::Protocol>,
    host: Host,
    end: End,
    lease: Option<Lease<S::Protocol>>,
    phase: Phase<S>,
    table: Table,
}

pub(crate) struct Accepted<S: Connection> {
    pub(crate) state: S,
    pub(crate) call: Call<S::Protocol>,
    pub(crate) lease: Lease<S::Protocol>,
}

pub(crate) enum Call<P: Calls> {
    Answered(Circuit<P>),
    Ringing(Ring<P>),
}

enum Phase<S: Connection> {
    Idle,
    Placing(Placing<S::Protocol>),
    Connected(Carried<S>),
    Listening(Rings<S::Protocol>),
    Ringing(Ring<S::Protocol>),
    Cleared(Cleared<S::Protocol>),
    Finished,
}

enum Ending<P: Calls> {
    Circuit { circuit: Box<Circuit<P>>, writer: CircuitWriter<P>, unsent: Option<ToCircuit<P>> },
    Unanswered { given_up: Pin<Box<dyn Future<Output = ()> + Send>> },
}

struct Cleared<P: Calls> {
    end_of_file: EndOfFile,
    ending: Option<Ending<P>>,
}

enum EndOfFile {
    Unsent,
    Sent,
}

struct Placing<P: Calls> {
    dialing: Dialing<P>,
    waiting: Option<Waiting>,
}

struct Waiting {
    reply: oneshot::Sender<Reply>,
    interrupted: mpsc::Receiver<()>,
}

struct Carried<S: Connection> {
    cookie: Cookie,
    circuit: Circuit<S::Protocol>,
    writer: CircuitWriter<S::Protocol>,
    undelivered: Option<Bytes>,
}

struct CircuitWriter<P: Calls> {
    packets: mpsc::Sender<ToCircuit<P>>,
    changes: mpsc::UnboundedSender<P::Setting>,
}

enum ToCircuit<P: Calls> {
    Data(Bytes),
    Under(P::Under),
    Qualified(P::Qualified),
    Disconnect(Option<P::Clear>),
}

struct WritePermit<P: Calls>(Option<mpsc::OwnedPermit<ToCircuit<P>>>);

struct FromProgram<P: Calls> {
    permit: WritePermit<P>,
    received: io::Result<Received>,
}

enum Event<P: Calls> {
    Asked(Option<Command>),
    Stepped(Step<P>),
    Interrupted,
    Closed(io::Result<()>),
    Ended(Closed<P>),
    Ringing(Ring<P>),
    Finished,
}

impl<S: Connection> Socket<S>
where
    socket::Accepted: From<Accepted<S>>,
{
    pub(crate) fn new(
        cookie: Cookie,
        inode: Inode,
        state: S,
        end: End,
        host: Host,
        table: Table,
    ) -> Self {
        let names = S::names_handle(&host).clone();
        Self { cookie, inode, state, names, host, end, lease: None, phase: Phase::Idle, table }
    }

    pub(crate) fn accepted(
        cookie: Cookie,
        inode: Inode,
        accepted: Accepted<S>,
        end: End,
        host: Host,
        table: Table,
    ) -> Self {
        let names = S::names_handle(&host).clone();
        let Accepted { state, call, lease } = accepted;
        let phase = match call {
            Call::Answered(circuit) => Phase::Connected(Carried::new(cookie, circuit)),
            Call::Ringing(ring) => Phase::Ringing(ring),
        };
        Self { cookie, inode, state, names, host, end, lease: Some(lease), phase, table }
    }

    pub(crate) async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        loop {
            let event = tokio::select! {
                command = commands.recv() => Event::Asked(command),
                event = self.phase.next(&mut self.end, &self.state) => event,
            };
            match event {
                Event::Asked(Some(command)) => self.command(command).await,
                Event::Asked(None) => return,
                Event::Stepped(step) => self.stepped(step).await,
                Event::Interrupted => self.interrupted(),
                Event::Closed(closed) => return self.closed(closed, commands).await,
                Event::Ended(closed) => self.ended(&closed),
                Event::Ringing(ring) => self.answer_or_refuse(ring).await,
                Event::Finished => return,
            }
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Call(asking) => self.answer(asking).await,
            Command::EmptyRead { peeked, entered, reply } => {
                let _ = reply.send(self.empty_read(peeked, entered));
            }
            Command::GiveBack { caller, call, reply } => {
                let _ = reply.send(self.give_back(&caller, &call));
            }
            Command::Line { neighbors, reply } => {
                let _ = reply.send(self.line(&neighbors).await);
            }
            Command::Control { control, reply } => {
                let _ = reply.send(self.control(&control));
            }
        }
    }

    fn control(&mut self, control: &Control) -> ControlReply {
        match self.state.controlled(control, (self.host.clock)()) {
            Controlled::Elsewhere => return ControlReply::NotThisCircuit,
            Controlled::Refused(errno) => return ControlReply::Answered(Reply::failed(errno)),
            Controlled::Change(setting) => self.change(setting),
            Controlled::Kill => self.kill(),
        }
        ControlReply::Answered(Reply::done(Vec::new()))
    }

    fn kill(&mut self) {
        let phase = std::mem::replace(&mut self.phase, Phase::Finished);
        let ending = phase.ending(self.state.clear());
        self.enter_cleared(ending);
    }

    async fn answer(&mut self, asking: Asking) {
        let Asking { call, uid, reply, interrupted } = asking;
        let privilege = Privilege::new(uid);
        let association = self.host.associations.of(uid, privilege);
        match self.state.decide(call, association, privilege, &self.host.interfaces()) {
            Decision::Reply(replied) => {
                let _ = reply.send(replied);
            }
            Decision::Hold(hold) => {
                let _ = reply.send(self.hold(hold).await.unwrap_or_else(Reply::failed));
            }
            Decision::HoldAndListen(hold) => {
                let _ = reply.send(self.hold_and_listen(hold).await);
            }
            Decision::Place(place) => {
                self.discard_waiting();
                self.place(place, Some(Waiting { reply, interrupted })).await;
            }
            Decision::ReplyAndPlace { reply: replied, place } => {
                self.discard_waiting();
                let _ = reply.send(replied);
                self.place(place, None).await;
            }
            Decision::ReplyAndChange { reply: replied, setting } => {
                let _ = reply.send(replied);
                self.change(setting);
            }
            Decision::ReplyAndDiscard { reply: replied, count } => {
                self.discard(count).await;
                let _ = reply.send(replied);
            }
            Decision::ReplyAndListen { reply: replied } => {
                self.listen().await;
                let _ = reply.send(replied);
            }
            Decision::ReplyAndWrite { reply: replied, packet } => {
                self.carry(ToCircuit::Data(packet)).await;
                let _ = reply.send(replied);
            }
            Decision::ReplyAndWriteUnder { reply: replied, packet } => {
                self.carry(ToCircuit::Under(packet)).await;
                let _ = reply.send(replied);
            }
            Decision::Ask(ask) => self.ask(ask, reply).await,
        }
        self.answer_ringing().await;
    }

    fn empty_read(&mut self, peeked: bool, entered: Monotonic) -> Reply {
        let replied = self.state.empty_read(entered);
        if !peeked
            && let Phase::Cleared(_) = self.phase
            && let Err(why) = self.end.send_end_of_file_again()
        {
            tracing::debug!("socket {}: sending end of file again: {why}", self.cookie);
        }
        replied
    }

    fn give_back(&self, caller: &[u8], call: &OwnedFd) -> Reply {
        let Phase::Listening(_) = self.phase else { return Reply::failed(Errno::INVAL) };
        match self.end.outgoing.try_send(caller, Some(call.as_fd())) {
            Ok(_) => Reply::done(Vec::new()),
            Err(why) => {
                tracing::debug!("socket {}: queueing a call given back: {why}", self.cookie);
                Reply::failed(linux::errno_of_io(&why))
            }
        }
    }

    fn ended(&mut self, closed: &Closed<S::Protocol>) {
        tracing::debug!("socket {}: the circuit ended: {closed}", self.cookie);
        self.state.ended(closed, (self.host.clock)());
        self.enter_cleared(None);
    }

    fn enter_cleared(&mut self, ending: Option<Ending<S::Protocol>>) {
        if let Err(why) = self.end.finish() {
            tracing::warn!("socket {}: shutting down the program's end: {why}", self.cookie);
        }
        self.phase = Phase::Cleared(Cleared { end_of_file: EndOfFile::Unsent, ending });
    }

    async fn closed(mut self, closed: io::Result<()>, mut commands: mpsc::Receiver<Command>) {
        if let Err(why) = closed {
            tracing::debug!("socket {}: reading the program's end: {why}", self.cookie);
        }
        let phase = std::mem::replace(&mut self.phase, Phase::Finished);
        let Some(mut ending) = phase.ending(self.state.clear()) else { return };
        self.state.closed();
        loop {
            tokio::select! {
                () = ending.ended() => return,
                Some(command) = commands.recv() => self.command_once_closed(command, &mut ending).await,
            }
        }
    }

    async fn command_once_closed(&mut self, command: Command, ending: &mut Ending<S::Protocol>) {
        match command {
            Command::Line { neighbors, reply } => {
                let _ = reply.send(self.line_once_closed(&neighbors, ending).await);
            }
            Command::Control { control, reply } => {
                let _ = reply.send(self.control_once_closed(&control, ending));
            }
            Command::Call(_) | Command::EmptyRead { .. } | Command::GiveBack { .. } => {}
        }
    }

    async fn line_once_closed(
        &mut self,
        neighbors: &NeighborNumbers,
        ending: &mut Ending<S::Protocol>,
    ) -> Option<String> {
        let status;
        let reported = match ending {
            Ending::Circuit { circuit, .. } => {
                status = circuit.status().await.ok();
                status.as_ref().map_or(Reported::Nothing, Reported::Status)
            }
            Ending::Unanswered { .. } => Reported::Nothing,
        };
        let (interfaces, now) = (self.host.interfaces(), (self.host.clock)());
        self.state.line(self.cookie, Inode::NO_FILE, reported, &interfaces, neighbors, now)
    }

    fn control_once_closed(
        &mut self,
        control: &Control,
        ending: &Ending<S::Protocol>,
    ) -> ControlReply {
        match self.state.controlled(control, (self.host.clock)()) {
            Controlled::Elsewhere => return ControlReply::NotThisCircuit,
            Controlled::Refused(errno) => return ControlReply::Answered(Reply::failed(errno)),
            Controlled::Change(setting) => ending.change(setting),
            Controlled::Kill => self.state.closed(),
        }
        ControlReply::Answered(Reply::done(Vec::new()))
    }

    async fn line(&mut self, neighbors: &NeighborNumbers) -> Option<String> {
        let status;
        let reported = match &self.phase {
            Phase::Ringing(ring) => Reported::Caller(ring.rung.caller()),
            Phase::Connected(carried) => {
                status = carried.circuit.status().await.ok();
                status.as_ref().map_or(Reported::Nothing, Reported::Status)
            }
            Phase::Idle
            | Phase::Placing(_)
            | Phase::Listening(_)
            | Phase::Cleared(_)
            | Phase::Finished => Reported::Nothing,
        };
        let (interfaces, now) = (self.host.interfaces(), (self.host.clock)());
        self.state.line(self.cookie, self.inode, reported, &interfaces, neighbors, now)
    }

    fn change(&self, setting: <S::Protocol as calls::Protocol>::Setting) {
        if let Phase::Connected(carried) = &self.phase {
            carried.writer.change(setting);
        }
    }

    async fn carry(&mut self, packet: ToCircuit<S::Protocol>) {
        if let Phase::Connected(carried) = &self.phase {
            carried.writer.reserve().await.send(packet);
        }
    }

    async fn hold(&mut self, hold: S::Hold) -> Result<Reply, Errno> {
        self.names.hold_instead(&mut self.lease, S::name(&hold)).await?;
        Ok(self.state.bound(hold))
    }

    async fn hold_and_listen(&mut self, hold: S::Hold) -> Reply {
        match self.hold(hold).await {
            Ok(replied) => {
                self.listen().await;
                replied
            }
            Err(errno) => Reply::failed(errno),
        }
    }

    async fn place(&mut self, place: Place<S::Protocol>, waiting: Option<Waiting>) {
        match self.dial(place).await {
            Ok(dialing) => self.phase = Phase::Placing(Placing { dialing, waiting }),
            Err(errno) => {
                let waiting = still_waiting(waiting);
                let outcome = self.state.failed(errno, asker(&waiting));
                self.complete_connect(outcome, waiting).await;
            }
        }
    }

    async fn dial(&mut self, place: Place<S::Protocol>) -> Result<Dialing<S::Protocol>, Errno> {
        let Place { from, dial } = place;
        if let Origin::Held(name) = &from {
            self.names.hold_instead(&mut self.lease, name.clone()).await?;
        }
        self.names.dial(from, dial).await.map_err(|why| linux::errno_of(&why))
    }

    async fn stepped(&mut self, step: Step<S::Protocol>) {
        match step {
            Step::Dialing { .. } => {}
            Step::Progress(made) => self.state.progressed(&made, (self.host.clock)()),
            Step::Connected(circuit) => self.connected(circuit).await,
            Step::Failed(why) => self.failed(&why).await,
        }
    }

    async fn connected(&mut self, circuit: Circuit<S::Protocol>) {
        let waiting = still_waiting(self.phase.waiting());
        self.phase = Phase::Connected(Carried::new(self.cookie, circuit));
        let outcome = self.state.connected(asker(&waiting));
        self.complete_connect(outcome, waiting).await;
    }

    async fn failed(&mut self, why: &NotConnected<S::Protocol>) {
        let waiting = still_waiting(self.phase.waiting());
        self.phase = Phase::Idle;
        let outcome = self.state.not_connected(why, asker(&waiting));
        self.complete_connect(outcome, waiting).await;
    }

    fn interrupted(&mut self) {
        if let Some(waiting) = still_waiting(self.phase.waiting()) {
            self.state.interrupted();
            let _ = waiting.reply.send(Reply::Fill);
        }
    }

    async fn ask(&mut self, ask: Ask<S>, reply: oneshot::Sender<Reply>) {
        let replied = match ask {
            Ask::Status(asked) => self.status(asked).await,
            Ask::Identity(asked) => self.identity(asked).await,
            Ask::Uid(id) => socket::uid(self.host.associations.uid(id)),
            Ask::Route(change) => routes::change(self.host.control.as_ref(), change).await,
            Ask::Associations(change) => socket::changed(self.host.associations.change(change)),
            Ask::Control(control) => return self.table.control(control, reply),
        };
        let _ = reply.send(replied);
    }

    async fn status(&mut self, asked: S::Status) -> Reply {
        let Phase::Connected(carried) = &self.phase else { return Reply::failed(Errno::NOTCONN) };
        match carried.circuit.status().await {
            Ok(status) => self.state.circuit_info(asked, &status),
            Err(why) => Reply::failed(linux::errno_of(&why)),
        }
    }

    async fn identity(&mut self, asked: S::Identity) -> Reply {
        let Some(packetd) = self.host.packetd.borrow().clone() else {
            return Reply::failed(Errno::NETDOWN);
        };
        match packetd.configuration().await {
            Ok(configuration) => self.state.identity_info(asked, &configuration.identity),
            Err(why) => Reply::failed(linux::errno_of(&why)),
        }
    }

    async fn answer_ringing(&mut self) {
        let Ringing::Answer(settings) = self.state.ringing() else { return };
        let Phase::Ringing(ring) = &mut self.phase else { return };
        match ring.rung.answer(settings).await {
            Ok(circuit) => self.connected(circuit).await,
            Err(NotConnected::Error(Error::Malformed(why))) => {
                self.ended(&Closed::Gone(Gone::Unreadable(why)));
            }
            Err(why) => tracing::debug!("socket {}: answering its call: {why}", self.cookie),
        }
    }

    async fn listen(&mut self) {
        if let Some(lease) = &self.lease {
            self.phase = Phase::Listening(self.names.listen(lease).await);
        }
    }

    async fn answer_or_refuse(&mut self, ring: Ring<S::Protocol>) {
        let waiting = match self.end.outgoing.waiting(self.host.charge) {
            Ok(waiting) => waiting,
            Err(why) => {
                tracing::warn!("socket {}: counting the calls waiting: {why}", self.cookie);
                return ring.rung.reject(None).await;
            }
        };
        match self.state.decide_call(ring.rung.caller(), waiting, &self.host.interfaces()) {
            CallDecision::Refuse => ring.rung.reject(None).await,
            CallDecision::Answer(answer) => self.accept(ring, *answer).await,
        }
    }

    async fn accept(&mut self, ring: Ring<S::Protocol>, answer: Answer<S>) {
        let Answer { settings, socket, caller } = answer;
        let Some(lease) = &self.lease else { return ring.rung.reject(None).await };
        let lease = match self.names.share(lease).await {
            Ok(lease) => lease,
            Err(errno) => {
                tracing::warn!("socket {}: holding its name again: {errno}", self.cookie);
                return ring.rung.reject(None).await;
            }
        };
        let call = match answer_unless_held(ring, settings, socket.ringing()).await {
            Ok(call) => call,
            Err(why) => {
                tracing::debug!("socket {}: answering a call: {why}", self.cookie);
                return;
            }
        };
        let accepted = Accepted { state: socket, call, lease };
        let program = match self.table.accept(accepted.into()).await {
            Ok(program) => program,
            Err(why) => {
                tracing::warn!("socket {}: making a socket for a call: {why}", self.cookie);
                return;
            }
        };
        if let Err(why) = self.end.outgoing.try_send(&caller, Some(program.as_fd())) {
            tracing::debug!("socket {}: queueing a call to be accepted: {why}", self.cookie);
        }
    }

    async fn complete_connect(&mut self, outcome: ConnectOutcome, waiting: Option<Waiting>) {
        match outcome {
            ConnectOutcome::Reply(reply) => {
                if let Some(waiting) = waiting {
                    let _ = waiting.reply.send(reply);
                }
            }
            ConnectOutcome::DiscardFiller { count } => self.discard(count).await,
            ConnectOutcome::Nothing => {}
        }
    }

    fn discard_waiting(&mut self) {
        if let Err(why) = self.end.incoming.discard_waiting() {
            tracing::warn!("socket {}: discarding what the program wrote: {why}", self.cookie);
        }
    }

    async fn discard(&mut self, count: u32) {
        let mut left = count as usize;
        while left > 0 {
            match self.end.incoming.receive_up_to(left).await {
                Ok(Received::Message(message)) => left -= message.data.len(),
                Ok(Received::Closed) => return,
                Err(why) => {
                    tracing::warn!("socket {}: discarding the filler: {why}", self.cookie);
                    return;
                }
            }
        }
    }
}

fn still_waiting(waiting: Option<Waiting>) -> Option<Waiting> {
    waiting.filter(|waiting| !waiting.reply.is_closed())
}

fn asker(waiting: &Option<Waiting>) -> Asker {
    if waiting.is_some() { Asker::Waiting } else { Asker::Gone }
}

async fn answer_unless_held<P: Calls>(
    mut ring: Ring<P>,
    settings: Settings<P::Setting>,
    ringing: Ringing<P::Setting>,
) -> Result<Call<P>, NotConnected<P>> {
    if let Ringing::Held = ringing {
        return Ok(Call::Ringing(ring));
    }
    ring.rung.answer(settings).await.map(Call::Answered)
}

impl<S: Connection> Phase<S> {
    async fn next(&mut self, end: &mut End, state: &S) -> Event<S::Protocol> {
        match self {
            Self::Idle => Event::Closed(end.incoming.closed().await),
            Self::Ringing(ring) => tokio::select! {
                ended = ring.ended() => Event::Ended(ended),
                closed = end.incoming.closed() => Event::Closed(closed),
            },
            Self::Placing(placing) => placing.next(&end.incoming).await,
            Self::Connected(carried) => carried.next(end, state).await,
            Self::Listening(rings) => tokio::select! {
                Some(ring) = rings.recv() => Event::Ringing(ring),
                closed = end.incoming.closed() => Event::Closed(closed),
            },
            Self::Cleared(cleared) => Event::Closed(cleared.hung_up(end).await),
            Self::Finished => Event::Finished,
        }
    }

    fn ending(
        self,
        clear: Option<<S::Protocol as calls::Protocol>::Clear>,
    ) -> Option<Ending<S::Protocol>> {
        match self {
            Self::Connected(Carried { circuit, writer, .. }) => {
                let unsent = Some(ToCircuit::Disconnect(clear));
                Some(Ending::Circuit { circuit: Box::new(circuit), writer, unsent })
            }
            Self::Placing(Placing { dialing, .. }) => {
                Some(Ending::Unanswered { given_up: Box::pin(dialing.abandon(clear)) })
            }
            Self::Ringing(ring) => {
                Some(Ending::Unanswered { given_up: Box::pin(ring.rung.reject(clear)) })
            }
            Self::Cleared(cleared) => cleared.ending,
            Self::Idle | Self::Listening(_) | Self::Finished => None,
        }
    }

    fn waiting(&mut self) -> Option<Waiting> {
        match self {
            Self::Placing(placing) => placing.waiting.take(),
            Self::Idle
            | Self::Connected(_)
            | Self::Listening(_)
            | Self::Ringing(_)
            | Self::Cleared(_)
            | Self::Finished => None,
        }
    }
}

impl<P: Calls> Ending<P> {
    async fn ended(&mut self) {
        match self {
            Self::Unanswered { given_up } => given_up.await,
            Self::Circuit { circuit, writer, unsent } => loop {
                tokio::select! {
                    permit = writer.reserve(), if unsent.is_some() => {
                        if let Some(disconnect) = unsent.take() {
                            permit.send(disconnect);
                        }
                    }
                    received = circuit.recv() => if let packet::Received::Closed(_) = received {
                        return;
                    },
                }
            },
        }
    }

    fn change(&self, setting: P::Setting) {
        if let Self::Circuit { writer, .. } = self {
            writer.change(setting);
        }
    }
}

impl<P: Calls> Cleared<P> {
    async fn hung_up(&mut self, end: &End) -> io::Result<()> {
        let Self { end_of_file, ending } = self;
        loop {
            tokio::select! {
                hung_up = end_of_file.then_hang_up(end) => return hung_up,
                () = disconnected(ending) => *ending = None,
            }
        }
    }
}

async fn disconnected<P: Calls>(ending: &mut Option<Ending<P>>) {
    match ending {
        Some(ending) => ending.ended().await,
        None => std::future::pending().await,
    }
}

impl EndOfFile {
    async fn then_hang_up(&mut self, end: &End) -> io::Result<()> {
        if let Self::Unsent = self {
            match end.send_end_of_file().await {
                Ok(()) => *self = Self::Sent,
                Err(why) if why.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(why) => return Err(why),
            }
        }
        end.hung_up().await
    }
}

impl<P: Calls> Placing<P> {
    async fn next(&mut self, incoming: &Incoming) -> Event<P> {
        let Self { dialing, waiting } = self;
        tokio::select! {
            Some(step) = dialing.next() => Event::Stepped(step),
            Some(()) = async { waiting.as_mut()?.interrupted.recv().await } => Event::Interrupted,
            closed = incoming.closed() => Event::Closed(closed),
        }
    }
}

impl<S: Connection> Carried<S> {
    fn new(cookie: Cookie, circuit: Circuit<S::Protocol>) -> Self {
        let writer = CircuitWriter::start(cookie, circuit.writer());
        Self { cookie, circuit, writer, undelivered: None }
    }

    async fn next(&mut self, end: &mut End, state: &S) -> Event<S::Protocol> {
        let End { incoming, outgoing, .. } = end;
        let reading = state.reading();
        loop {
            let held = self.undelivered.as_deref();
            tokio::select! {
                received = self.circuit.recv(), if held.is_none() => {
                    if let Some(ended) = self.take_from_circuit(received, state) {
                        return ended;
                    }
                }
                sent = outgoing.send(held.unwrap_or_default(), None), if held.is_some() => {
                    match sent {
                        Ok(count) => self.delivered(count),
                        Err(why) => return Event::Closed(Err(why)),
                    }
                }
                from = from_program(&self.writer, incoming, reading) => match from.received {
                    Ok(Received::Message(message)) => match state.written(message.data) {
                        Written::Send(packet) => from.permit.send(ToCircuit::Data(packet)),
                        Written::Under(packet) => from.permit.send(ToCircuit::Under(packet)),
                        Written::Qualified(data) => from.permit.send(ToCircuit::Qualified(data)),
                        Written::Dropped => {}
                    },
                    Ok(Received::Closed) => return Event::Closed(Ok(())),
                    Err(why) => return Event::Closed(Err(why)),
                },
            }
        }
    }

    fn delivered(&mut self, count: usize) {
        let Some(mut data) = self.undelivered.take() else { return };
        data.advance(count);
        if !data.is_empty() {
            self.undelivered = Some(data);
        }
    }

    fn take_from_circuit(
        &mut self,
        received: packet::Received<S::Protocol>,
        state: &S,
    ) -> Option<Event<S::Protocol>> {
        match received {
            packet::Received::Packet(data) => self.undelivered = Some(state.received(data)),
            packet::Received::Under(packet) => {
                self.undelivered = state.received_under(packet);
                if self.undelivered.is_none() {
                    tracing::debug!("socket {}: a packet under another PID dropped", self.cookie);
                }
            }
            packet::Received::Closed(closed) => return Some(Event::Ended(closed)),
            packet::Received::Reset(why) => {
                tracing::debug!("socket {}: the circuit was reset: {why:?}", self.cookie);
            }
            packet::Received::Lost(why) => {
                tracing::debug!("socket {}: the circuit lost data: {why:?}", self.cookie);
            }
            packet::Received::Dropped(count) => {
                tracing::debug!("socket {}: the circuit dropped {count:?}", self.cookie);
            }
            packet::Received::Through(through) => {
                tracing::debug!("socket {}: the circuit now goes {through:?}", self.cookie);
            }
            packet::Received::Qualified(data) => self.undelivered = Some(state.qualified(data)),
            packet::Received::Interrupt(data) => {
                tracing::debug!("socket {}: an interrupt dropped: {data:?}", self.cookie);
            }
        }
        None
    }
}

async fn from_program<P: Calls>(
    writer: &CircuitWriter<P>,
    incoming: &mut Incoming,
    reading: Reading,
) -> FromProgram<P> {
    match reading {
        Reading::Packets => {
            let permit = writer.reserve().await;
            FromProgram { permit, received: incoming.receive().await }
        }
        Reading::Nothing => {
            let closed = incoming.closed().await;
            FromProgram { permit: WritePermit(None), received: closed.map(|()| Received::Closed) }
        }
    }
}

impl<P: Calls> CircuitWriter<P> {
    fn start(cookie: Cookie, writer: Writer<P>) -> Self {
        let (packets, waiting) = mpsc::channel(WRITE_QUEUE);
        let (changes, changed) = mpsc::unbounded_channel();
        tokio::spawn(write(cookie, writer, waiting, changed));
        Self { packets, changes }
    }

    async fn reserve(&self) -> WritePermit<P> {
        WritePermit(self.packets.clone().reserve_owned().await.ok())
    }

    fn change(&self, setting: P::Setting) {
        let _ = self.changes.send(setting);
    }
}

impl<P: Calls> WritePermit<P> {
    fn send(self, message: ToCircuit<P>) {
        if let Some(permit) = self.0 {
            permit.send(message);
        }
    }
}

async fn send_split<P: Calls>(writer: &Writer<P>, mut data: Bytes) -> Result<(), Unsent> {
    let mut longest = data.len();
    while !data.is_empty() {
        let piece = data.slice(..longest.min(data.len()));
        let length = piece.len();
        match writer.send(piece).await {
            Ok(()) => data.advance(length),
            Err(Unsent::TooLarge { largest, .. }) => longest = largest as usize,
            Err(why) => return Err(why),
        }
    }
    Ok(())
}

async fn write<P: Calls>(
    cookie: Cookie,
    writer: Writer<P>,
    mut packets: mpsc::Receiver<ToCircuit<P>>,
    mut changes: mpsc::UnboundedReceiver<P::Setting>,
) {
    loop {
        tokio::select! {
            message = packets.recv() => match message {
                Some(ToCircuit::Data(packet)) => {
                    if let Err(why) = send_split(&writer, packet).await {
                        tracing::debug!("socket {cookie}: writing to the circuit: {why}");
                    }
                }
                Some(ToCircuit::Under(packet)) => {
                    if let Err(why) = writer.send_under(packet).await {
                        tracing::debug!("socket {cookie}: writing under a PID to the circuit: {why}");
                    }
                }
                Some(ToCircuit::Qualified(data)) => {
                    if let Err(why) = writer.send_qualified(data).await {
                        tracing::debug!("socket {cookie}: writing qualified data to the circuit: {why}");
                    }
                }
                Some(ToCircuit::Disconnect(clear)) => return writer.disconnect(clear).await,
                None => break,
            },
            Some(setting) = changes.recv() => match writer.set(setting).await {
                Ok(Ok(_)) => {}
                Ok(Err(refused)) => {
                    tracing::debug!("socket {cookie}: packetd refused an option: {refused:?}");
                }
                Err(why) => tracing::debug!("socket {cookie}: setting an option on the circuit: {why}"),
            },
        }
    }
    writer.disconnect(None).await;
}
