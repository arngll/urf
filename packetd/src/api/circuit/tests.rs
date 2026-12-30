// SPDX-License-Identifier: ISC

use std::num::NonZeroU8;
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use urf::packet::calls::{Ax25, Circuit, Netrom, Protocol, Rose, SequenceNumbers};
use urf::packet::link::{Link, Medium};
use urf::packet::wire::{Bounded, Via};
use urf::rose::Address;
use urf::rose::codec::packet::{Cause as ClearCause, InterruptData, ResetCause};
use urf::station::testing::id;
use urf::{ax25, netrom, port, rose};
use urf_protocol::ax25::{Modulus, Pid};

use super::*;
use crate::listener::{self, Kind, Listeners, Listing, Ports, Takes};
use crate::pids::Unlisted;
use crate::port::loopback_link;
use crate::session::{Attachment, Clear, Loss, Reset, UP_CAPACITY};
use crate::switch::LinkKey;

const SOON: Duration = Duration::from_secs(5);

struct Up<P: Rings> {
    circuit: Handle<P>,
    link: Attachment,
}

struct Client<P: Rings> {
    writes: mpsc::UnboundedSender<Result<AttachRequest<P>, Unreadable>>,
    said: mpsc::Receiver<Said<P>>,
}

async fn soon<T>(what: &str, waited: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, waited).await.unwrap_or_else(|_| panic!("no {what}"))
}

fn up<P: Rings>(established: &P::Established) -> Up<P> {
    up_carrying(established, Carries::OnePid)
}

fn up_carrying<P: Rings>(established: &P::Established, carries: Carries) -> Up<P> {
    let (link, session) = session::attach();
    let (circuit, mailbox) = mailbox(Number(2));
    let setup = Setup {
        number: Number(1),
        up: super::Up { session, heard: VecDeque::new(), inbound: true, carries },
        mailbox,
        switch: switch::Handle::with_no_ports(),
        table: Weak::new(),
    };
    start(setup, established);
    Up { circuit, link }
}

fn cable() -> Link {
    let port = "cable".parse::<port::Name>().unwrap();
    Link { port, medium: Medium::Wire, bit_rate: 0, largest_frame: 256 }
}

fn ax25_up() -> Up<Ax25> {
    up(&over_ax25(0xF0))
}

fn every_pid_up() -> Up<Ax25> {
    let listeners = Listeners::new();
    let takes = Takes::Only(Listing { octets: [0xCC].into(), peers: vec![] });
    listeners.bind(Kind::Ax25, listener::Address::Station(id("KZ2X-7")), Ports::Every, takes);
    let taps = crate::switch::Taps::default();
    let (address, port) = (id("KZ2X-7"), crate::port::num(1));
    let unlisted = Unlisted { listeners, taps, address, port };
    up_carrying(&over_ax25(0xF0), Carries::Station(unlisted))
}

fn over_ax25(pid: u8) -> ax25::wire::Established {
    ax25::wire::Established {
        remote: id("N7LEM"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        effective: ax25::wire::Effective {
            version: Some(ax25::wire::Version::V2_0),
            modulus: Some(Modulus::Mod8),
            window: 4,
            n1: 256,
            paclen: 256,
            pid,
            compression: false,
        },
        largest_packet: 256,
        link: cable(),
    }
}

fn over_netrom() -> netrom::wire::Established {
    netrom::wire::Established {
        remote: netrom::wire::Address { node: id("N7LEM"), user: id("N7LEM") },
        local: netrom::wire::Address { node: id("KZ2X-7"), user: id("KZ2X-7") },
        window: 4,
        largest_packet: 32_639,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W1AW"),
            link: cable(),
            local: id("KZ2X"),
        },
    }
}

fn rose_up() -> Up<Rose> {
    let at = |address: &str, call| rose::wire::Station {
        address: address.parse::<Address>().unwrap(),
        ax25: id(call),
    };
    up(&rose::wire::Established {
        remote: at("2043651001", "N7LEM").into(),
        local: at("2043651002", "KZ2X-7").into(),
        lci: 1,
        largest_packet: 32_639,
        through: ax25::wire::NeighborLinked {
            neighbor: id("W1AW"),
            link: cable(),
            local: id("KZ2X"),
        },
    })
}

impl<P: Rings> Up<P> {
    async fn try_attach(&self) -> Result<Client<P>, Refused> {
        let (writes, written) = mpsc::unbounded_channel();
        let (events, said) = mpsc::channel(1);
        let written = Box::pin(UnboundedReceiverStream::new(written));
        soon("answer", self.circuit.attach(written, events)).await?;
        Ok(Client { writes, said })
    }

    async fn attach(&self) -> Client<P> {
        self.try_attach().await.unwrap()
    }

    async fn status(&self) -> CircuitStatus<P> {
        soon("status", self.circuit.status()).await.expect("the circuit is there")
    }

    async fn over(self) {
        soon("end", self.circuit.messages.closed()).await;
    }

    fn says(&self, received: Received) {
        self.link.room().unwrap().expect("room").send(received);
    }

    async fn asked(&self) -> Request {
        soon("request", async {
            loop {
                if let Ok(asked) = self.link.requests().try_recv() {
                    return asked.into();
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
    }

    async fn aborted(&self) -> Option<Clear> {
        soon("abort", async {
            loop {
                if let Ok(clear) = self.link.aborts().try_recv() {
                    return clear;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
    }
}

impl<P: Rings> Client<P> {
    fn writes(&self, message: AttachRequest<P>) {
        assert!(self.writes.send(Ok(message)).is_ok(), "the stream is read");
    }

    fn controls(&self, control: Control<P>) {
        self.writes(AttachRequest::Control(control));
    }

    async fn reads(&mut self) -> AttachEvent<P> {
        soon("event", self.said.recv()).await.expect("the stream goes on").unwrap()
    }

    async fn refused(&mut self) -> (Option<ErrorReason>, String) {
        let last = soon("end", self.said.recv()).await.expect("a status").unwrap_err();
        assert!(soon("end", self.said.recv()).await.is_none());
        (status::reason(&last), last.message().to_owned())
    }

    async fn closes(&mut self, why: Cause<P::Ended>) {
        assert_eq!(self.reads().await, AttachEvent::Closed(why));
        assert!(soon("end", self.said.recv()).await.is_none(), "Closed is last");
    }
}

fn text(data: &'static str) -> Received {
    Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(data.as_bytes()) }
}

fn write<P: Protocol>(data: &'static str) -> AttachRequest<P> {
    AttachRequest::Data(Bytes::from_static(data.as_bytes()))
}

fn sent(pid: u8, data: &'static str) -> Request {
    Request::Data { pid: Pid::from(pid), data: Bytes::from_static(data.as_bytes()) }
}

fn read<P: Protocol>(data: &'static str) -> AttachEvent<P> {
    AttachEvent::Data(Bytes::from_static(data.as_bytes()))
}

fn paclen(length: u32) -> ax25::wire::Setting {
    ax25::wire::Setting::Paclen(Bounded::new(length).unwrap())
}

fn value(setting: ax25::wire::Setting) -> AttachEvent<Ax25> {
    AttachEvent::Response(Response::Option(setting))
}

fn no<P: Protocol>(why: OptionRefused) -> AttachEvent<P> {
    AttachEvent::Response(Response::Refused(why))
}

const SHUTDOWN: Cause<ax25::wire::Ended> = Cause::Protocol(ax25::wire::Ended::Shutdown);
const DISCONNECTED: Cause<ax25::wire::Ended> = Cause::Protocol(ax25::wire::Ended::Disconnected);

#[tokio::test]
async fn packets_go_both_ways_and_the_client_hears_what_its_link_lost() {
    let up = ax25_up();
    let mut client = up.attach().await;
    client.writes(write("hello"));
    assert_eq!(up.asked().await, sent(0xF0, "hello"));
    up.says(text("one"));
    up.says(Received::Reset(Reset::Remote));
    up.says(Received::Lost(Loss::Decompression));
    up.says(text("three"));
    assert_eq!(client.reads().await, read("one"));
    assert_eq!(client.reads().await, AttachEvent::Reset(ax25::wire::Restarted::Remote));
    assert_eq!(client.reads().await, AttachEvent::Lost(ax25::wire::Lost::Decompression));
    assert_eq!(client.reads().await, read("three"));
}

#[tokio::test]
async fn a_circuit_is_attached_once() {
    let up = ax25_up();
    let mut client = up.attach().await;
    assert_eq!(up.try_attach().await.err(), Some(Refused::AlreadyOpen));
    up.says(text("still here"));
    assert_eq!(client.reads().await, read("still here"));
    drop(client);
    assert_eq!(up.asked().await, Request::Disconnect(None));
    assert_eq!(up.try_attach().await.err(), Some(Refused::AlreadyOpen));
}

#[tokio::test(start_paused = true)]
async fn controls_take_effect_among_the_data_and_are_answered_in_order() {
    let up = ax25_up();
    let mut client = up.attach().await;
    let pid = |pid: u8| ax25::wire::Setting::Pid(pid.try_into().unwrap());
    client.writes(write("before"));
    client.controls(Control::Set(paclen(64)));
    client.controls(Control::Get(ax25::wire::OptionName::Window));
    client.controls(Control::Set(ax25::wire::Setting::N1(Bounded::new(128).unwrap())));
    let far = Malformed::new("control.set.window", "far too wide");
    client.writes.send(Err(Unreadable::OutOfRange(far))).unwrap();
    client.controls(Control::Set(pid(0xF1)));
    client.controls(Control::Get(ax25::wire::OptionName::Pid));
    client.writes(write("after"));

    assert_eq!(up.asked().await, sent(0xF0, "before"));
    let Request::Ax25(set) = up.asked().await else { panic!("not an option") };
    assert_eq!(set.ask, Ask::Set(paclen(64)));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty(), "the next waits for the answer");
    set.answer(Some(paclen(60)));
    assert_eq!(client.reads().await, value(paclen(60)));
    let Request::Ax25(get) = up.asked().await else { panic!("not an option") };
    assert_eq!(get.ask, Ask::Get(ax25::wire::OptionName::Window));
    get.answer(None);
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    assert_eq!(client.reads().await, no(OptionRefused::OutOfRange));
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    assert_eq!(client.reads().await, value(pid(0xF0)));
    assert_eq!(up.asked().await, sent(0xF0, "after"));
}

#[tokio::test]
async fn what_cannot_be_written_ends_the_stream_and_the_circuit_with_it() {
    let refuses = async |written, reason, why: &str| {
        let up = ax25_up();
        let mut client = up.attach().await;
        client.writes.send(written).unwrap();
        assert_eq!(client.refused().await, (reason, why.to_owned()));
        assert_eq!(up.asked().await, Request::Disconnect(None));
    };
    let too_large = Ok(AttachRequest::Data(Bytes::from(vec![0; 257])));
    let why = "data: 257 bytes is more than the 256 of a packet here";
    refuses(too_large, Some(ErrorReason::Malformed), why).await;
    let again = Ok(AttachRequest::Attach(Attach { circuit: Circuit::new(Bytes::new()) }));
    let why = "attach: only the first message names a circuit";
    refuses(again, Some(ErrorReason::Malformed), why).await;
    let broken = Err(Unreadable::Over(Status::internal("not a message")));
    refuses(broken, None, "not a message").await;
}

fn under(pid: u8, data: &'static str) -> ax25::wire::Under {
    ax25::wire::Under { pid, data: Bytes::from_static(data.as_bytes()) }
}

fn said_under(pid: u8, data: &'static str) -> Received {
    Received::Data { pid: Pid::from(pid), data: Bytes::from_static(data.as_bytes()) }
}

#[tokio::test]
async fn each_packet_of_an_every_pid_circuit_says_its_pid_and_one_written_with_none_is_text() {
    let up = every_pid_up();
    let mut client = up.attach().await;
    for (pid, data) in [(0xCD, "arp"), (0xF0, "text"), (0x42, "other")] {
        up.says(said_under(pid, data));
        assert_eq!(client.reads().await, AttachEvent::Under(under(pid, data)));
    }
    client.writes(AttachRequest::Under(under(0xCD, "arp")));
    client.writes(write("text"));
    client.writes(AttachRequest::Under(under(0xF0, "named")));
    for (pid, data) in [(0xCD, "arp"), (0xF0, "text"), (0xF0, "named")] {
        assert_eq!(up.asked().await, sent(pid, data));
    }
}

#[tokio::test]
async fn a_packet_under_a_pid_an_every_pid_circuit_does_not_carry_ends_the_stream() {
    let malformed = Some(ErrorReason::Malformed);
    for (pid, reason, why) in [
        (0x01, malformed, "data.pid: 0x01 is the provider's"),
        (0x08, malformed, "data.pid: 0x08 is the provider's"),
        (0xCF, malformed, "data.pid: 0xCF is the provider's"),
        (0xCC, Some(ErrorReason::InUse), "another client holds that name"),
    ] {
        let up = every_pid_up();
        let mut client = up.attach().await;
        client.writes(AttachRequest::Under(under(pid, "x")));
        assert_eq!(client.refused().await, (reason, why.to_owned()));
        assert_eq!(up.asked().await, Request::Disconnect(None));
    }
}

#[tokio::test]
async fn a_circuit_that_carries_one_pid_takes_a_packet_that_names_it_and_no_other() {
    let up: Up<Ax25> = up(&over_ax25(0xCC));
    let mut client = up.attach().await;
    client.writes(AttachRequest::Under(under(0xCC, "named")));
    client.writes(write("not named"));
    assert_eq!(up.asked().await, sent(0xCC, "named"));
    assert_eq!(up.asked().await, sent(0xCC, "not named"));
    up.says(said_under(0xCC, "heard"));
    assert_eq!(client.reads().await, read("heard"));
    client.writes(AttachRequest::Under(under(0xF0, "text")));
    let why = "data.pid: 0xF0 is not the circuit's PID".to_owned();
    assert_eq!(client.refused().await, (Some(ErrorReason::Malformed), why));
    assert_eq!(up.asked().await, Request::Disconnect(None));
}

#[tokio::test]
async fn the_largest_packet_of_an_every_pid_circuit_is_the_same_under_any_pid() {
    let up = every_pid_up();
    let mut client = up.attach().await;
    let packet = |length| {
        let data = Bytes::from(vec![0; length]);
        AttachRequest::Under(ax25::wire::Under { pid: 0xCD, data })
    };
    client.writes(packet(256));
    let longest = Request::Data { pid: Pid::from(0xCD), data: Bytes::from(vec![0; 256]) };
    assert_eq!(up.asked().await, longest);
    client.writes(packet(257));
    let why = "data: 257 bytes is more than the 256 of a packet here".to_owned();
    assert_eq!(client.refused().await, (Some(ErrorReason::Malformed), why));
}

#[tokio::test]
async fn whether_a_circuit_carries_every_pid_is_read_and_not_set() {
    use ax25::wire::Setting::EveryPid;
    for (up, every_pid) in [(every_pid_up(), true), (ax25_up(), false)] {
        let mut client = up.attach().await;
        client.controls(Control::Get(ax25::wire::OptionName::EveryPid));
        assert_eq!(client.reads().await, value(EveryPid(every_pid)));
        client.controls(Control::Set(EveryPid(!every_pid)));
        assert_eq!(client.reads().await, no(OptionRefused::NotLive));
        client.controls(Control::Get(ax25::wire::OptionName::EveryPid));
        assert_eq!(client.reads().await, value(EveryPid(every_pid)));
    }
}

fn stream_up() -> Up<Ax25> {
    up_carrying(&over_ax25(0xF0), Carries::Stream)
}

#[tokio::test]
async fn a_stream_is_written_messages_of_any_length_and_an_empty_one_is_ignored() {
    let up = stream_up();
    let mut client = up.attach().await;
    let long = Bytes::from(vec![b'x'; 70_000]);
    client.writes(AttachRequest::Data(long.clone()));
    client.writes(write(""));
    client.writes(AttachRequest::Under(under(0xF0, "named")));
    assert_eq!(up.asked().await, Request::Data { pid: Pid::NoLayer3, data: long });
    assert_eq!(up.asked().await, sent(0xF0, "named"));
    let figures = up.status().await.figures;
    assert_eq!((figures.packets_sent, figures.bytes_sent), (2, 70_005));
    up.says(text("heard"));
    assert_eq!(client.reads().await, read("heard"));
}

#[tokio::test]
async fn a_flush_keeps_its_place_among_what_a_stream_is_written() {
    let up = stream_up();
    let client = up.attach().await;
    for message in [write("one"), AttachRequest::Flush, write("two")] {
        client.writes(message);
    }
    assert_eq!(up.asked().await, sent(0xF0, "one"));
    assert_eq!(up.asked().await, Request::Flush);
    assert_eq!(up.asked().await, sent(0xF0, "two"));
}

#[tokio::test]
async fn a_flush_of_a_packet_circuit_ends_the_attachment() {
    for up in [ax25_up(), every_pid_up()] {
        let mut client = up.attach().await;
        client.writes(AttachRequest::Flush);
        let why = "flush: the circuit is not a stream".to_owned();
        assert_eq!(client.refused().await, (Some(ErrorReason::Malformed), why));
        assert_eq!(up.asked().await, Request::Disconnect(None));
    }
}

#[tokio::test]
async fn whether_a_circuit_is_a_stream_is_read_and_not_set() {
    use ax25::wire::Setting::Stream;
    for (up, stream) in [(stream_up(), true), (ax25_up(), false), (every_pid_up(), false)] {
        let mut client = up.attach().await;
        client.controls(Control::Get(ax25::wire::OptionName::Stream));
        assert_eq!(client.reads().await, value(Stream(stream)));
        client.controls(Control::Set(Stream(!stream)));
        assert_eq!(client.reads().await, no(OptionRefused::NotLive));
        client.controls(Control::Get(ax25::wire::OptionName::Stream));
        assert_eq!(client.reads().await, value(Stream(stream)));
    }
}

#[tokio::test]
async fn the_status_of_a_stream_and_of_no_other_circuit_says_the_size_it_is_cut_at() {
    for (up, size) in [(stream_up(), Some(128)), (ax25_up(), None)] {
        assert_eq!(up.status().await.effective_packet_size, None);
        up.link.report_figures(session::Figures {
            paclen: Bounded::new(256),
            effective_packet_size: Bounded::new(128),
            ..session::Figures::default()
        });
        assert_eq!(up.status().await.effective_packet_size, size);
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_behind_what_cannot_be_written_is_sent() {
    let up = ax25_up();
    let mut client = up.attach().await;
    up.says(text("unread"));
    soon("event", async {
        while client.said.is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    client.writes(AttachRequest::Data(Bytes::from(vec![0; 257])));
    client.writes(write("after"));
    assert_eq!(up.asked().await, Request::Disconnect(None));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty());
    assert_eq!(client.reads().await, read("unread"));
    let why = "data: 257 bytes is more than the 256 of a packet here".to_owned();
    assert_eq!(client.refused().await, (Some(ErrorReason::Malformed), why));
}

#[tokio::test]
async fn an_option_out_of_range_after_a_disconnect_ends_the_stream() {
    let up = ax25_up();
    let mut client = up.attach().await;
    client.controls(Control::Disconnect(None));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    let far = Malformed::new("control.set.window", "far too wide");
    client.writes.send(Err(Unreadable::OutOfRange(far))).unwrap();
    let why = "control.set.window: far too wide".to_owned();
    assert_eq!(client.refused().await, (Some(ErrorReason::Malformed), why));
}

#[tokio::test]
async fn a_client_with_seven_answers_unread_is_read_no_further() {
    let (events, _said) = mpsc::channel::<Said<Ax25>>(1);
    let reads = |answers| {
        let answer = || Ok(AttachEvent::Response(Response::Disconnecting));
        let saying = std::iter::repeat_with(answer).take(answers).collect();
        Output::Open(Open { events: events.clone(), saying }).has_room()
    };
    assert_eq!([6, 7].map(reads), [true, false]);
}

#[tokio::test]
async fn a_message_is_read_once_the_last_has_been_taken_and_answered() {
    let (_link, session) = session::attach();
    let (_reader, writer) = session.split();
    let more = || {
        let more: [Result<AttachRequest<Ax25>, Unreadable>; 1] = [Ok(write("more"))];
        Input::new(Box::pin(tokio_stream::iter(more)))
    };
    let reads = |mut input: Input<Ax25>, room| {
        matches!(input.next(&writer, room).now_or_never(), Some(In::Read(Some(_))))
    };
    assert!(reads(more(), true));
    assert!(!reads(more(), false));
    let (_answer, asked) = oneshot::channel();
    assert!(!reads(Input { asked: Some(Asked::Option(asked)), ..more() }, true));
    let queue = VecDeque::from([sent(0xF0, "last")]);
    assert!(!reads(Input { queue, ..more() }, true));
}

#[tokio::test]
async fn a_client_that_finishes_writing_has_asked_for_a_disconnect_and_reads_on() {
    let up = ax25_up();
    let Client { writes, said } = up.attach().await;
    writes.send(Ok(write("bye"))).unwrap();
    drop(writes);
    assert_eq!(up.asked().await, sent(0xF0, "bye"));
    assert_eq!(up.asked().await, Request::Disconnect(None));
    up.link.report_figures(session::Figures { acknowledged: 1, ..session::Figures::default() });
    up.says(text("so long"));
    let mut client = Client { writes: mpsc::unbounded_channel().0, said };
    assert_eq!(client.reads().await, read("so long"));
    up.link.send_closed(Closed::Local);
    client.closes(SHUTDOWN).await;
}

const RESET: Cause<ax25::wire::Ended> = Cause::Protocol(ax25::wire::Ended::Reset);
const ALL_ACKNOWLEDGED: Cause<ax25::wire::Ended> =
    Cause::Protocol(ax25::wire::Ended::DmAllAcknowledged);

#[tokio::test]
async fn a_client_is_owed_what_it_wrote_wherever_it_waits() {
    let wrote = session::DOWN_CAPACITY as u64 + 1;
    for (acknowledged, asks, why, told) in [
        (wrote - 1, false, Closed::NoLink, RESET),
        (wrote, false, Closed::NoLink, ALL_ACKNOWLEDGED),
        (wrote - 1, true, Closed::Normal, DISCONNECTED),
        (wrote, true, Closed::Normal, SHUTDOWN),
    ] {
        let up = ax25_up();
        let mut client = up.attach().await;
        for _ in 0..wrote {
            client.writes(write("x"));
        }
        until_written(&up, wrote).await;
        if asks {
            drop(std::mem::replace(&mut client.writes, mpsc::unbounded_channel().0));
            assert_eq!(up.asked().await, sent(0xF0, "x"));
            soon("leaving", async {
                while !up.link.leaving() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
        }
        up.link.report_figures(session::Figures { acknowledged, ..session::Figures::default() });
        up.link.send_closed(why);
        client.closes(told).await;
    }
}

#[tokio::test]
async fn a_cause_once_told_does_not_change_when_the_client_writes_again() {
    let up = ax25_up();
    let mut client = up.attach().await;
    for unread in ["one", "two", "three"] {
        up.says(text(unread));
    }
    let up = up.ends(Vec::new(), Closed::NoLink);
    assert_eq!(up.ended().await, (State::Closed, Some(ALL_ACKNOWLEDGED)));
    client.writes(write("late"));
    until_written(&up, 1).await;
    assert_eq!(up.ended().await, (State::Closed, Some(ALL_ACKNOWLEDGED)));
    for unread in ["one", "two", "three"] {
        assert_eq!(client.reads().await, read(unread));
    }
    client.closes(ALL_ACKNOWLEDGED).await;
}

#[tokio::test(start_paused = true)]
async fn a_circuit_not_yet_attached_holds_the_link_off_and_loses_nothing() {
    let up = ax25_up();
    for _ in 0..20 {
        while let Some(room) = up.link.room().unwrap() {
            room.send(text("x"));
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let mut client = up.attach().await;
    for _ in 0..UP_CAPACITY {
        assert_eq!(client.reads().await, read("x"));
    }
}

#[tokio::test]
async fn a_circuit_whose_stream_is_lost_sends_what_it_accepted_and_disconnects() {
    let up = ax25_up();
    let client = up.attach().await;
    for _ in 0..=session::DOWN_CAPACITY {
        client.writes(write("x"));
    }
    let accepted = session::DOWN_CAPACITY as u64 + 1;
    assert_eq!(until_written(&up, accepted).await.unsent, u32::try_from(accepted).unwrap());
    drop(client);
    for _ in 0..accepted {
        assert_eq!(up.asked().await, sent(0xF0, "x"));
    }
    assert_eq!(up.asked().await, Request::Disconnect(None));
    let CircuitStatus { attached, state, .. } = up.status().await;
    assert_eq!((attached, state), (false, State::Disconnecting));
    for _ in 0..2 * UP_CAPACITY {
        let room = soon("room", async {
            loop {
                match up.link.room().unwrap() {
                    Some(room) => return room,
                    None => tokio::time::sleep(Duration::from_millis(1)).await,
                }
            }
        });
        room.await.send(text("unheard"));
    }
    let Up { circuit, link } = up;
    link.send_closed(Closed::Normal);
    Up { circuit, link: session::attach().0 }.over().await;
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_follows_what_was_written_and_the_client_reads_on_until_it_is_done() {
    let up = ax25_up();
    let mut client = up.attach().await;
    client.writes(write("last words"));
    client.controls(Control::Disconnect(None));
    assert_eq!(up.asked().await, sent(0xF0, "last words"));
    assert_eq!(up.asked().await, Request::Disconnect(None));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    client.controls(Control::Disconnect(None));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    up.says(text("wait"));
    assert_eq!(client.reads().await, read("wait"));
    client.writes(write("more"));
    let why = "message: follows the end of the circuit".to_owned();
    assert_eq!(client.refused().await, (Some(ErrorReason::Malformed), why));

    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty(), "it is asked for once");
}

#[tokio::test]
async fn a_link_that_reads_nothing_more_knows_that_a_circuit_whose_stream_is_lost_is_leaving() {
    let up = ax25_up();
    let client = up.attach().await;
    for _ in 0..=session::DOWN_CAPACITY {
        client.writes(write("x"));
    }
    until_written(&up, session::DOWN_CAPACITY as u64 + 1).await;
    assert!(!up.link.leaving());
    drop(client);
    soon("leaving", async {
        while !up.link.leaving() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_abort_passes_what_waits_and_the_control_before_it_is_answered() {
    let up = ax25_up();
    let mut client = up.attach().await;
    for _ in 0..session::DOWN_CAPACITY {
        client.writes(write("x"));
    }
    client.controls(Control::Set(paclen(64)));
    until_written(&up, session::DOWN_CAPACITY as u64).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(up.circuit.abort(None).await, Ok(Found::Live));
    assert_eq!(up.aborted().await, None);
    assert_eq!(up.circuit.abort(None).await, Ok(Found::Live));
    assert!(up.link.aborts().is_empty(), "it is asked for once");
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    up.link.finish(vec![text("heard")], Closed::Normal);
    assert_eq!(client.reads().await, read("heard"));
    client.closes(Cause::Local(Local::Aborted)).await;
}

#[tokio::test]
async fn an_abort_cuts_a_disconnect_short() {
    let up = ax25_up();
    let mut client = up.attach().await;
    client.controls(Control::Disconnect(None));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    assert_eq!(up.circuit.abort(None).await, Ok(Found::Live));
    assert_eq!(up.aborted().await, None);
    up.link.send_closed(Closed::Normal);
    client.closes(Cause::Local(Local::Aborted)).await;
}

#[tokio::test]
async fn a_circuit_aborted_before_it_is_attached_is_gone_once_its_link_is_down() {
    let Up { circuit, link } = ax25_up();
    link.room().unwrap().expect("room").send(text("unread"));
    assert_eq!(circuit.abort(None).await, Ok(Found::Live));
    let up = Up { circuit, link };
    assert_eq!(up.aborted().await, None);
    let Up { circuit, link } = up;
    link.send_closed(Closed::Normal);
    Up { circuit, link: session::attach().0 }.over().await;
}

#[tokio::test(start_paused = true)]
async fn a_link_that_ended_first_says_why_though_the_client_aborts_afterwards() {
    let Up { circuit, link } = ax25_up();
    let up = Up { circuit, link: session::attach().0 };
    let mut client = up.attach().await;
    link.finish(vec![text("a"), text("b"), text("c")], Closed::Normal);
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(up.circuit.abort(None).await, Ok(Found::Ended));
    for said in ["a", "b", "c"] {
        assert_eq!(client.reads().await, read(said));
    }
    client.closes(DISCONNECTED).await;
}

async fn closed_unattached() -> Up<Ax25> {
    let Up { circuit, link } = ax25_up();
    link.finish(vec![text("unread")], Closed::Timeout);
    let up = Up { circuit, link: session::attach().0 };
    soon("close", async {
        while up.status().await.state != State::Closed {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    up
}

#[tokio::test]
async fn a_circuit_that_closes_unattached_is_kept_until_its_client_reads_its_end() {
    let up = closed_unattached().await;
    let mut client = up.attach().await;
    assert_eq!(client.reads().await, read("unread"));
    client.closes(Cause::Protocol(ax25::wire::Ended::TimedOut)).await;
    up.over().await;
}

#[tokio::test]
async fn a_circuit_that_closed_unattached_is_discarded_by_an_abort() {
    let up = closed_unattached().await;
    assert_eq!(up.circuit.abort(None).await, Ok(Found::Ended));
    up.over().await;
}

#[tokio::test]
async fn a_circuit_whose_client_is_reaped_disconnects_in_order_and_says_why() {
    let up = ax25_up();
    let mut client = up.attach().await;
    client.writes(write("last words"));
    assert_eq!(up.asked().await, sent(0xF0, "last words"));
    let Up { circuit, link } = up;
    drop(circuit);
    let up = Up { circuit: mailbox::<Ax25>(Number(2)).0, link };
    assert_eq!(up.asked().await, Request::Disconnect(None));
    up.says(text("wait"));
    assert_eq!(client.reads().await, read("wait"));
    up.link.send_closed(Closed::Normal);
    client.closes(Cause::Local(Local::OwnerGone)).await;
}

#[tokio::test]
async fn a_circuit_whose_client_is_reaped_before_it_attaches_is_disconnected() {
    let Up { circuit, link } = ax25_up();
    drop(circuit);
    let up = Up { circuit: mailbox::<Ax25>(Number(2)).0, link };
    assert_eq!(up.asked().await, Request::Disconnect(None));
}

#[tokio::test]
async fn a_rose_circuit_carries_qualified_data_resets_and_the_causes_of_its_clears() {
    let up = rose_up();
    let mut client = up.attach().await;
    client.writes(AttachRequest::Qualified(Bytes::from_static(b"\x01\x02")));
    assert_eq!(up.asked().await, Request::Qualified(Bytes::from_static(b"\x01\x02")));
    up.says(Received::Qualified(Bytes::from_static(b"\x03")));
    assert_eq!(client.reads().await, AttachEvent::Qualified(Bytes::from_static(b"\x03")));
    up.says(Received::Reset(Reset::Rose { cause: ResetCause::LocalProcedure, diagnostic: 7 }));
    let reset = rose::wire::Cause { cause: 5, diagnostic: 7 };
    assert_eq!(client.reads().await, AttachEvent::Reset(reset));
    client.controls(Control::Disconnect(Some(rose::wire::Cause { cause: 0, diagnostic: 9 })));
    assert_eq!(
        up.asked().await,
        Request::Disconnect(Some(Clear { cause: ClearCause::DteOriginated, diagnostic: 9 }))
    );
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    up.link.send_closed(Closed::Cleared {
        cause: ClearCause::DteOriginated,
        diagnostic: 9,
        failed_at: None,
        local: true,
    });
    let cause = rose::wire::Cause { cause: 0, diagnostic: 9 };
    let cleared = rose::wire::Cleared { cause, local: true, failed_at: None };
    client.closes(Cause::Protocol(cleared)).await;
}

fn interrupt_data(octets: &'static [u8]) -> InterruptData {
    InterruptData::new(Bytes::from_static(octets)).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_rose_circuit_carries_interrupts_both_ways_and_answers_each_the_client_asks_for() {
    let up = rose_up();
    let mut client = up.attach().await;
    client.controls(Control::Interrupt(interrupt_data(b"\x01")));
    client.writes(write("after"));
    let Request::Interrupt(asked) = up.asked().await else { panic!("not an interrupt") };
    assert_eq!(asked.data, interrupt_data(b"\x01"));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty(), "the next waits for the answer");
    asked.answer(Ok(()));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Interrupted(Ok(()))));
    assert_eq!(up.asked().await, sent(0xF0, "after"));

    client.controls(Control::Interrupt(interrupt_data(b"\x02")));
    let Request::Interrupt(asked) = up.asked().await else { panic!("not an interrupt") };
    asked.answer(Err(rose::wire::InterruptRefused::NoInterrupts));
    let refused = Response::Interrupted(Err(rose::wire::InterruptRefused::NoInterrupts));
    assert_eq!(client.reads().await, AttachEvent::Response(refused));

    up.says(Received::Interrupt(interrupt_data(b"\x03")));
    assert_eq!(client.reads().await, AttachEvent::Interrupt(interrupt_data(b"\x03")));
}

#[tokio::test(start_paused = true)]
async fn a_circuit_asks_for_a_reset_and_nothing_written_after_it_goes_before_it_is_answered() {
    let up = rose_up();
    let mut client = up.attach().await;
    let why = rose::wire::Cause { cause: 0x80, diagnostic: 9 };
    client.controls(Control::Reset(Some(why)));
    client.writes(write("after"));
    let Request::Reset(asked) = up.asked().await else { panic!("not a reset") };
    assert_eq!((asked.cause, asked.diagnostic), (ResetCause::Other(0x80), 9));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty(), "the next waits for the answer");
    asked.answer(Ok(()));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Reset(Ok(()))));
    assert_eq!(up.asked().await, sent(0xF0, "after"));

    client.controls(Control::Reset(None));
    let Request::Reset(asked) = up.asked().await else { panic!("not a reset") };
    assert_eq!((asked.cause, asked.diagnostic), (ResetCause::DteOriginated, 0));
    asked.answer(Err(ResetRefused::NotReady));
    let refused = Response::Reset(Err(ResetRefused::NotReady));
    assert_eq!(client.reads().await, AttachEvent::Response(refused));
}

async fn is_refused_a_reset<P: Rings>(up: Up<P>) {
    let mut client = up.attach().await;
    client.controls(Control::Reset(None));
    let refused = Response::Reset(Err(ResetRefused::NoReset));
    assert_eq!(client.reads().await, AttachEvent::Response(refused));
    assert!(up.link.requests().is_empty());
}

#[tokio::test]
async fn a_netrom_circuit_and_an_ax25_one_under_a_pid_have_no_reset_to_ask_for() {
    is_refused_a_reset::<Netrom>(up(&over_netrom())).await;
    is_refused_a_reset::<Ax25>(up(&over_ax25(0xCC))).await;
}

#[tokio::test]
async fn an_ax25_circuit_that_owns_its_link_asks_the_link_for_a_reset() {
    for up in [ax25_up(), every_pid_up()] {
        let client = up.attach().await;
        client.controls(Control::Reset(None));
        assert_eq!(up.asked().await, Request::reset(ResetCause::DteOriginated, 0));
    }
}

#[tokio::test]
async fn an_abort_of_a_rose_circuit_gives_the_cause_of_its_clear() {
    let up = rose_up();
    let clear = Clear { cause: ClearCause::RemoteProcedure, diagnostic: 3 };
    assert_eq!(up.circuit.abort(Some(clear)).await, Ok(Found::Live));
    assert_eq!(up.aborted().await, Some(clear));
}

async fn until_written<P: Rings>(up: &Up<P>, sent: u64) -> Figures {
    soon("packet sent", async {
        loop {
            let figures = up.circuit.status().await.expect("the circuit is there").figures;
            if figures.packets_sent == sent {
                return figures;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
}

#[tokio::test]
async fn a_circuits_figures_are_what_crossed_the_stream_and_what_its_link_reports() {
    let up = rose_up();
    let mut client = up.attach().await;
    client.writes(write("hello"));
    client.writes(AttachRequest::Qualified(Bytes::from_static(b"by")));
    let figures = until_written(&up, 2).await;
    assert!(figures.since_heard < SOON, "connected just now");
    let written = Figures {
        packets_sent: 2,
        bytes_sent: 7,
        unsent: 2,
        since_heard: figures.since_heard,
        ..Figures::default()
    };
    assert_eq!(figures, written);

    let heard = std::time::Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
    up.link.report_figures(session::Figures {
        taken: 1,
        acknowledged: 1,
        frames: session::Frames { sent: 9, again: 3, received: 8, rejects: 2, heard: Some(heard) },
        sending: session::Sending {
            round_trip: Some(Duration::from_secs(4)),
            window: NonZeroU8::new(2),
            unsent: 1,
            unacknowledged: 2,
            sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        },
        link: None,
        paclen: None,
        effective_packet_size: None,
        call: None,
        through: None,
        resets: 1,
        closed: None,
    });
    up.says(text("73"));
    assert_eq!(client.reads().await, read("73"));
    let figures = up.circuit.status().await.unwrap().figures;
    assert!((60..65).contains(&figures.since_heard.as_secs()));
    let expected = Figures {
        packets_received: 1,
        bytes_received: 2,
        frames_sent: 9,
        frames_received: 8,
        retransmissions: 3,
        rejects: 2,
        round_trip: Some(Duration::from_secs(4)),
        window: 2,
        unsent: 2,
        unacknowledged: 2,
        since_heard: figures.since_heard,
        sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        resets: 1,
        ..written
    };
    assert_eq!(figures, expected);
}

#[tokio::test]
async fn a_netrom_circuits_status_has_the_window_in_force_once_its_router_reports_one() {
    let up: Up<Netrom> = up(&over_netrom());
    assert_eq!(up.status().await.established, over_netrom());

    let sending = session::Sending { window: NonZeroU8::new(2), ..session::Sending::default() };
    up.link.report_figures(session::Figures { sending, ..session::Figures::default() });
    let narrower = netrom::wire::Established { window: 2, ..over_netrom() };
    assert_eq!(up.status().await.established, narrower);
}

#[tokio::test]
async fn a_netrom_circuits_status_has_the_first_neighbor_it_has_now() {
    let up: Up<Netrom> = up(&over_netrom());
    let through = Some(LinkKey::between(crate::port::num(1), "W7BBB", "KZ2X"));
    up.link.report_figures(session::Figures { through, ..session::Figures::default() });
    let through = ax25::wire::NeighborLinked {
        neighbor: id("W7BBB"),
        link: loopback_link(),
        local: id("KZ2X"),
    };
    let rerouted = netrom::wire::Established { through, ..over_netrom() };
    assert_eq!(up.status().await.established, rerouted);
}

fn loopback_through(neighbor: &str, local: &str) -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked { neighbor: id(neighbor), link: loopback_link(), local: id(local) }
}

fn netrom_up_through_w1aw() -> Up<Netrom> {
    let through = loopback_through("W1AW", "KZ2X");
    up(&netrom::wire::Established { through, ..over_netrom() })
}

fn reports_through(up: &Up<Netrom>, neighbor: &str, local: &str, taken: u64) {
    let through = Some(LinkKey::between(crate::port::num(1), neighbor, local));
    up.link.report_figures(session::Figures { through, taken, ..session::Figures::default() });
}

#[tokio::test]
async fn a_netrom_circuits_client_is_told_the_link_beneath_it_each_time_it_changes() {
    let up = netrom_up_through_w1aw();
    let mut client = up.attach().await;
    reports_through(&up, "W1AW", "KZ2X", 0);
    up.says(text("one"));
    assert_eq!(client.reads().await, read("one"));

    reports_through(&up, "W7BBB", "KZ2X", 0);
    let to_w7bbb = loopback_through("W7BBB", "KZ2X");
    assert_eq!(client.reads().await, AttachEvent::Through(to_w7bbb));
    reports_through(&up, "W7BBB", "KZ2X", 1);
    up.says(text("two"));
    assert_eq!(client.reads().await, read("two"));

    reports_through(&up, "W7BBB", "KZ2X-7", 1);
    let from_kz2x_7 = loopback_through("W7BBB", "KZ2X-7");
    assert_eq!(client.reads().await, AttachEvent::Through(from_kz2x_7));
}

#[tokio::test]
async fn a_client_that_attaches_after_the_link_changed_is_told_the_link_there_is_now_first() {
    let up = netrom_up_through_w1aw();
    up.says(text("one"));
    reports_through(&up, "W7AAA", "KZ2X", 0);
    reports_through(&up, "W7BBB", "KZ2X", 0);
    let mut client = up.attach().await;
    let to_w7bbb = loopback_through("W7BBB", "KZ2X");
    assert_eq!(client.reads().await, AttachEvent::Through(to_w7bbb));
    assert_eq!(client.reads().await, read("one"));
}

#[tokio::test]
async fn a_rose_circuits_status_has_its_calls_state_and_the_time_left_of_its_timers() {
    let up = rose_up();
    assert_eq!(up.status().await.call, None);
    let now = std::time::Instant::now();
    let run_out = now.checked_sub(Duration::from_secs(1)).unwrap();
    let reported = |state, timer, idle| {
        let call = Some(session::Call::Rose(session::RoseCall { state, timer, idle }));
        up.link.report_figures(session::Figures { call, ..session::Figures::default() });
    };

    reported(rose::wire::CallState::DataTransfer, None, Some(now + Duration::from_secs(3600)));
    let call = up.status().await.call.unwrap();
    assert_eq!((call.state, call.timer_left), (rose::wire::CallState::DataTransfer, None));
    assert!((3595..=3600).contains(&call.idle_left.unwrap().as_secs()));

    reported(rose::wire::CallState::AwaitingClearConfirmation, Some(run_out), None);
    let expected = rose::wire::CallStatus {
        state: rose::wire::CallState::AwaitingClearConfirmation,
        timer_left: Some(Duration::ZERO),
        idle_left: None,
    };
    assert_eq!(up.status().await.call, Some(expected));
}

#[test]
fn an_ax25_circuits_status_has_the_time_left_of_each_timer_that_runs_and_the_tries() {
    let now = std::time::Instant::now();
    let after = |seconds| Some(now + Duration::from_secs(seconds));
    let left = |seconds| Some(Duration::from_secs(seconds));
    let none = session::Ax25Call::default();
    let nothing_left = ax25::wire::CallStatus {
        t1_left: None,
        t2_left: None,
        t3_left: None,
        idle_left: None,
        tries: 0,
    };
    let cases = [
        (none, nothing_left),
        (
            session::Ax25Call { t1: after(7), tries: 3, ..none },
            ax25::wire::CallStatus { t1_left: left(7), tries: 3, ..nothing_left },
        ),
        (
            session::Ax25Call { t2: after(1), ..none },
            ax25::wire::CallStatus { t2_left: left(1), ..nothing_left },
        ),
        (
            session::Ax25Call { t3: after(180), ..none },
            ax25::wire::CallStatus { t3_left: left(180), ..nothing_left },
        ),
        (
            session::Ax25Call { idle: after(600), ..none },
            ax25::wire::CallStatus { idle_left: left(600), ..nothing_left },
        ),
        (
            session::Ax25Call { t1: now.checked_sub(Duration::from_secs(1)), tries: 1, ..none },
            ax25::wire::CallStatus { t1_left: left(0), tries: 1, ..nothing_left },
        ),
    ];
    for (call, status) in cases {
        assert_eq!(Ax25::call_status(session::Call::Ax25(call), now), Some(status), "{call:?}");
    }
}

#[test]
fn a_netrom_circuits_status_has_the_time_left_of_each_timer_that_runs_and_the_tries() {
    let now = std::time::Instant::now();
    let after = |seconds| Some(now + Duration::from_secs(seconds));
    let left = |seconds| Some(Duration::from_secs(seconds));
    let none = session::NetromCall::default();
    let nothing_left = netrom::wire::CallStatus {
        t1_left: None,
        t2_left: None,
        busy_left: None,
        idle_left: None,
        tries: 0,
    };
    let cases = [
        (none, nothing_left),
        (
            session::NetromCall { t1: after(40), tries: 2, ..none },
            netrom::wire::CallStatus { t1_left: left(40), tries: 2, ..nothing_left },
        ),
        (
            session::NetromCall { t2: after(1), ..none },
            netrom::wire::CallStatus { t2_left: left(1), ..nothing_left },
        ),
        (
            session::NetromCall { busy: after(30), ..none },
            netrom::wire::CallStatus { busy_left: left(30), ..nothing_left },
        ),
        (
            session::NetromCall { idle: after(900), ..none },
            netrom::wire::CallStatus { idle_left: left(900), ..nothing_left },
        ),
    ];
    for (call, status) in cases {
        assert_eq!(Netrom::call_status(session::Call::Netrom(call), now), Some(status), "{call:?}");
    }
}

#[tokio::test]
async fn a_circuits_status_has_its_timers_once_its_thread_reports_them() {
    let on_a_link = ax25_up();
    assert_eq!(on_a_link.status().await.call, None);
    let call = Some(session::Call::Ax25(session::Ax25Call { tries: 2, ..Default::default() }));
    on_a_link.link.report_figures(session::Figures { call, ..session::Figures::default() });
    let expected = ax25::wire::CallStatus {
        t1_left: None,
        t2_left: None,
        t3_left: None,
        idle_left: None,
        tries: 2,
    };
    assert_eq!(on_a_link.status().await.call, Some(expected));

    let over_nodes: Up<Netrom> = up(&over_netrom());
    assert_eq!(over_nodes.status().await.call, None);
    let call = Some(session::Call::Netrom(session::NetromCall { tries: 3, ..Default::default() }));
    over_nodes.link.report_figures(session::Figures { call, ..session::Figures::default() });
    let expected = netrom::wire::CallStatus {
        t1_left: None,
        t2_left: None,
        busy_left: None,
        idle_left: None,
        tries: 3,
    };
    assert_eq!(over_nodes.status().await.call, Some(expected));
}

#[tokio::test]
async fn a_circuit_that_has_closed_keeps_its_figures_for_as_long_as_it_is_kept() {
    let Up { circuit, link } = ax25_up();
    let sent = session::Frames { sent: 5, ..session::Frames::default() };
    link.report_figures(session::Figures { frames: sent, ..session::Figures::default() });
    link.send_closed(Closed::Normal);
    let up = Up { circuit, link: session::attach().0 };
    assert_eq!(up.status().await.figures.frames_sent, 5);
}

impl<P: Rings> Up<P> {
    fn ends(self, unread: Vec<Received>, why: Closed) -> Self {
        let Self { circuit, link } = self;
        link.finish(unread, why);
        Self { circuit, link: session::attach().0 }
    }

    async fn ended(&self) -> (State, Option<Cause<P::Ended>>) {
        let CircuitStatus { state, ended, .. } = self.status().await;
        (state, ended)
    }
}

#[tokio::test]
async fn a_circuits_status_says_why_it_ended_while_its_client_has_data_to_read() {
    let up = ax25_up();
    let mut client = up.attach().await;
    for unread in ["one", "two", "three"] {
        up.says(text(unread));
    }
    assert_eq!(up.ended().await, (State::Connected, None));

    let up = up.ends(vec![text("four")], Closed::Timeout);
    let timed_out = Cause::Protocol(ax25::wire::Ended::TimedOut);
    assert_eq!(up.ended().await, (State::Closed, Some(timed_out.clone())));
    for unread in ["one", "two", "three"] {
        assert_eq!(client.reads().await, read(unread));
    }
    assert_eq!(up.ended().await, (State::Closed, Some(timed_out.clone())));
    assert_eq!(client.reads().await, read("four"));
    client.closes(timed_out).await;
}

#[tokio::test]
async fn an_aborted_circuits_status_says_so_while_its_client_has_data_to_read() {
    let up = ax25_up();
    let mut client = up.attach().await;
    for unread in ["one", "two", "three"] {
        up.says(text(unread));
    }
    assert_eq!(up.circuit.abort(None).await, Ok(Found::Live));
    let up = up.ends(Vec::new(), Closed::Normal);
    let aborted = Cause::Local(Local::Aborted);
    assert_eq!(up.ended().await, (State::Closed, Some(aborted.clone())));
    for unread in ["one", "two", "three"] {
        assert_eq!(client.reads().await, read(unread));
    }
    client.closes(aborted).await;
}

#[tokio::test]
async fn a_rose_circuits_status_has_the_cause_it_was_cleared_with_before_its_client_attaches() {
    let up = rose_up();
    let cleared = Closed::Cleared {
        cause: ClearCause::OutOfOrder,
        diagnostic: 7,
        failed_at: None,
        local: false,
    };
    let up = up.ends(vec![text("73")], cleared);
    let cause = rose::wire::Cause { cause: 0x09, diagnostic: 7 };
    let ended = Cause::Protocol(rose::wire::Cleared { cause, local: false, failed_at: None });
    assert_eq!(up.ended().await, (State::Closed, Some(ended.clone())));
    let mut client = up.attach().await;
    assert_eq!(client.reads().await, read("73"));
    client.closes(ended).await;
}
