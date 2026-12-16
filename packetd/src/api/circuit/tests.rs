// SPDX-License-Identifier: ISC

use std::time::Duration;

use futures_util::FutureExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_util::sync::CancellationToken;
use urf::types::port;
use urf::types::rose::Address;
use urf::types::station::testing::id;
use urf::wire::calls::{Ax25, Circuit, Protocol, Rose};
use urf::wire::link::{Link, Medium};
use urf::wire::{Bounded, Via, ax25, rose};
use urf_protocol::ax25::{Modulus, Pid};

use super::*;
use crate::session::{Attachment, Clear, Loss, Reset, UP_CAPACITY};

const SOON: Duration = Duration::from_secs(5);

struct Manual(mpsc::UnboundedSender<oneshot::Sender<()>>);

impl Timer for Manual {
    fn elapse(&self, after: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        assert_eq!(after, Duration::from_secs(300));
        let (fire, fired) = oneshot::channel();
        let _ = self.0.send(fire);
        Box::pin(async move {
            if fired.await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }
}

struct Up<P: Rings> {
    circuit: Handle<P>,
    link: Attachment,
    retentions: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
}

struct Client<P: Rings> {
    writes: mpsc::UnboundedSender<Result<AttachRequest<P>, Unreadable>>,
    said: mpsc::Receiver<Said<P>>,
    replaced: CancellationToken,
}

async fn soon<T>(what: &str, waited: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, waited).await.unwrap_or_else(|_| panic!("no {what}"))
}

fn up<P: Rings>(established: &P::Established) -> Up<P> {
    let (link, session) = session::attach();
    let (circuit, mailbox) = mailbox(Number(2));
    let (timer, retentions) = mpsc::unbounded_channel();
    let setup = Setup {
        number: Number(1),
        up: super::Up { session, heard: VecDeque::new(), inbound: true },
        mailbox,
        table: Weak::new(),
        retention: Arc::new(Manual(timer)),
    };
    start(setup, established);
    Up { circuit, link, retentions }
}

fn cable() -> Link {
    let port = port::Name::parse("cable").unwrap();
    Link { port, medium: Medium::Wire, bit_rate: 0, largest_frame: 256 }
}

fn ax25_up() -> Up<Ax25> {
    up(&ax25::Established {
        remote: id("N7LEM"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        effective: ax25::Effective {
            version: Some(ax25::Version::V2_0),
            modulus: Some(Modulus::Mod8),
            window: 4,
            n1: 256,
            paclen: 256,
            pid: 0xF0,
            compression: false,
        },
        largest_packet: 256,
        link: cable(),
    })
}

fn rose_up() -> Up<Rose> {
    let at = |address, call| rose::Station {
        address: Address::parse_str(address).unwrap(),
        callsign: id(call),
    };
    up(&rose::Established {
        remote: at("2043651001", "N7LEM"),
        local: at("2043651002", "KZ2X-7"),
        lci: 1,
        largest_packet: 32_639,
        through: ax25::NeighborLinked { neighbor: id("W1AW"), link: cable() },
    })
}

impl<P: Rings> Up<P> {
    async fn try_attach(&self, read: u64, last_event: u64) -> Result<Client<P>, Status> {
        let (writes, written) = mpsc::unbounded_channel();
        let (events, said) = mpsc::channel(1);
        let replaced = CancellationToken::new();
        let attach = Attach { circuit: Circuit::new(Bytes::new()), read, last_event };
        let opened = Opened { events, replaced: replaced.clone() };
        let written = Box::pin(UnboundedReceiverStream::new(written));
        soon("answer", self.circuit.attach(attach, written, opened)).await?;
        Ok(Client { writes, said, replaced })
    }

    async fn attach(&self, read: u64, last_event: u64, accepted: u64) -> Client<P> {
        let mut client = self.try_attach(read, last_event).await.unwrap();
        assert_eq!(client.reads().await, AttachEvent::Attached { accepted });
        client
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

    async fn refused(&mut self) -> (ErrorReason, String) {
        let last = soon("end", self.said.recv()).await.expect("a status").unwrap_err();
        assert!(soon("end", self.said.recv()).await.is_none());
        (status::reason(&last).unwrap(), last.message().to_owned())
    }

    async fn closes(&mut self, number: u64, why: Cause<P::Ended>) {
        assert_eq!(self.reads().await, AttachEvent::Event(number, Event::Closed(why)));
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

fn paclen(length: u32) -> ax25::Setting {
    ax25::Setting::Paclen(Bounded::new(length).unwrap())
}

fn value(setting: ax25::Setting) -> AttachEvent<Ax25> {
    AttachEvent::Response(Response::Option(setting))
}

fn no<P: Protocol>(why: OptionRefused) -> AttachEvent<P> {
    AttachEvent::Response(Response::Refused(why))
}

fn missed(bytes: u64) -> Event<Ax25> {
    Event::Loss { cause: Cause::Local(Local::Detached), bytes: Some(bytes) }
}

const SHUTDOWN: Cause<ax25::Ended> = Cause::Protocol(ax25::Ended::Shutdown);
const DISCONNECTED: Cause<ax25::Ended> = Cause::Protocol(ax25::Ended::Disconnected);

#[tokio::test]
async fn packets_go_both_ways_and_a_new_stream_is_told_what_was_accepted_and_what_was_lost() {
    let up = ax25_up();
    let mut first = up.attach(0, 0, 0).await;
    first.writes(write("hello"));
    assert_eq!(up.asked().await, sent(0xF0, "hello"));
    up.says(text("one"));
    up.says(Received::Reset(Reset::Remote));
    up.says(Received::Lost(Loss::Decompression));
    up.says(text("three"));
    assert_eq!(first.reads().await, read("one"));
    let reset = AttachEvent::Event(1, Event::Reset(ax25::Restarted::Remote));
    assert_eq!(first.reads().await, reset);
    let cause = Cause::Protocol(ax25::Lost::Decompression);
    let lost = AttachEvent::Event(2, Event::Loss { cause, bytes: None });
    assert_eq!(first.reads().await, lost);
    assert_eq!(first.reads().await, read("three"));

    let mut second = up.attach(3, 1, 5).await;
    assert!(first.replaced.is_cancelled());
    assert_eq!(second.reads().await, lost);
    assert_eq!(second.reads().await, AttachEvent::Event(3, missed(5)));
    up.says(text("four"));
    assert_eq!(second.reads().await, read("four"));
    assert!(!second.replaced.is_cancelled());
}

#[tokio::test]
async fn a_client_that_claims_what_it_was_not_sent_is_refused_and_the_stream_it_has_goes_on() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    for (read, last_event, why) in [
        (1, 0, "attach.read: 1 is more than the 0 sent"),
        (0, 1, "attach.last_event: 1 is not 0 to 0"),
    ] {
        let refused = up.try_attach(read, last_event).await.err().unwrap();
        assert_eq!(status::reason(&refused), Some(ErrorReason::Malformed));
        assert_eq!(refused.message(), why);
    }
    up.says(text("still here"));
    assert_eq!(client.reads().await, read("still here"));
}

#[tokio::test]
async fn controls_take_effect_among_the_data_and_are_answered_in_order() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    let pid = |pid: u8| ax25::Setting::Pid(pid.try_into().unwrap());
    client.writes(write("before"));
    client.controls(Control::Set(paclen(64)));
    client.controls(Control::Get(ax25::OptionName::Window));
    client.controls(Control::Set(ax25::Setting::N1(Bounded::new(128).unwrap())));
    let far = Malformed::new("control.set.window", "far too wide");
    client.writes.send(Err(Unreadable::OutOfRange(far))).unwrap();
    client.controls(Control::Set(pid(0xF1)));
    client.controls(Control::Get(ax25::OptionName::Pid));
    client.writes(write("after"));

    assert_eq!(up.asked().await, sent(0xF0, "before"));
    let Request::Ax25(set) = up.asked().await else { panic!("not an option") };
    assert_eq!(set.ask, Ask::Set(paclen(64)));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty(), "the next waits for the answer");
    set.answer(Some(paclen(60)));
    assert_eq!(client.reads().await, value(paclen(60)));
    let Request::Ax25(get) = up.asked().await else { panic!("not an option") };
    assert_eq!(get.ask, Ask::Get(ax25::OptionName::Window));
    get.answer(None);
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    assert_eq!(client.reads().await, no(OptionRefused::OutOfRange));
    assert_eq!(client.reads().await, value(pid(0xF1)));
    assert_eq!(client.reads().await, value(pid(0xF1)));
    assert_eq!(up.asked().await, sent(0xF1, "after"));
}

#[tokio::test]
async fn what_cannot_be_written_ends_the_stream_and_not_the_circuit() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    client.writes(AttachRequest::Data(Bytes::from(vec![0; 257])));
    let why = "data: 257 bytes is more than the 256 of a packet here".to_owned();
    assert_eq!(client.refused().await, (ErrorReason::Malformed, why));

    let mut client = up.attach(0, 0, 0).await;
    let circuit = Circuit::new(Bytes::new());
    client.writes(AttachRequest::Attach(Attach { circuit, read: 0, last_event: 0 }));
    let why = "attach: only the first message names a circuit".to_owned();
    assert_eq!(client.refused().await, (ErrorReason::Malformed, why));

    let mut client = up.attach(0, 0, 0).await;
    let broken = Status::internal("not a message");
    client.writes.send(Err(Unreadable::Over(broken))).unwrap();
    let last = soon("end", client.said.recv()).await.unwrap().unwrap_err();
    assert_eq!((last.code(), last.message()), (tonic::Code::Internal, "not a message"));

    let _client = up.attach(0, 0, 0).await;
    assert!(up.link.requests().is_empty());
    assert!(!up.link.gone());
}

#[tokio::test]
async fn nothing_behind_what_cannot_be_written_is_sent() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    up.says(text("unread"));
    soon("event", async {
        while client.said.is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    client.writes(AttachRequest::Data(Bytes::from(vec![0; 257])));
    client.writes(write("after"));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(up.link.requests().is_empty());
    assert_eq!(client.reads().await, read("unread"));
    let why = "data: 257 bytes is more than the 256 of a packet here".to_owned();
    assert_eq!(client.refused().await, (ErrorReason::Malformed, why));
}

#[tokio::test]
async fn an_option_out_of_range_after_a_disconnect_ends_the_stream() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    client.controls(Control::Disconnect(None));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    let far = Malformed::new("control.set.window", "far too wide");
    client.writes.send(Err(Unreadable::OutOfRange(far))).unwrap();
    let why = "control.set.window: far too wide".to_owned();
    assert_eq!(client.refused().await, (ErrorReason::Malformed, why));
}

fn attached(
    answers: usize,
    written: Vec<Result<AttachRequest<Ax25>, Unreadable>>,
) -> Attached<Ax25> {
    let (events, _) = mpsc::channel(1);
    let said = Opened { events, replaced: CancellationToken::new() };
    let saying = (0..answers).map(|_| Ok(AttachEvent::Response(Response::Aborted))).collect();
    Attached::new(said, Box::pin(tokio_stream::iter(written)), saying)
}

#[tokio::test]
async fn a_client_with_seven_answers_unread_is_read_no_further() {
    let (_link, session) = session::attach();
    let (_reader, writer) = session.split();
    let reads = |answers| {
        let mut attached = attached(answers, vec![Ok(write("more"))]);
        matches!(attached.incoming(&writer).now_or_never(), Some(In::Read(Some(_))))
    };
    assert_eq!([6, 7].map(reads), [true, false]);
    let takes = |answers, ahead: Result<Waiting<Ax25>, Unreadable>| {
        let mut attached = attached(answers, Vec::new());
        attached.written = None;
        attached.ahead.push_back(ahead);
        matches!(attached.incoming(&writer).now_or_never(), Some(In::Turn(_)))
    };
    let data = || Ok(Waiting::Data(Bytes::from_static(b"next")));
    assert_eq!([6, 7].map(|answers| takes(answers, data())), [true, false]);
    let far = || Err(Unreadable::OutOfRange(Malformed::new("control.set.window", "too wide")));
    assert_eq!([6, 7].map(|answers| takes(answers, far())), [true, false]);
}

#[tokio::test]
async fn two_messages_are_read_ahead_of_an_option_not_yet_answered() {
    let (_link, session) = session::attach();
    let (_reader, writer) = session.split();
    let reads = |ahead: usize| {
        let (_answer, asked) = oneshot::channel();
        let mut attached = attached(0, vec![Ok(write("more"))]);
        attached.asked = Some(asked);
        let waiting = || Ok(Waiting::Data(Bytes::from_static(b"next")));
        attached.ahead.extend(std::iter::repeat_with(waiting).take(ahead));
        matches!(attached.incoming(&writer).now_or_never(), Some(In::Read(Some(_))))
    };
    assert_eq!([0, 1, 2].map(reads), [true, true, false]);
}

#[tokio::test]
async fn a_client_that_has_finished_writing_still_reads() {
    let up = ax25_up();
    let Client { writes, mut said, replaced: _replaced } = up.attach(0, 0, 0).await;
    writes.send(Ok(write("bye"))).unwrap();
    drop(writes);
    assert_eq!(up.asked().await, sent(0xF0, "bye"));
    up.says(text("so long"));
    assert_eq!(soon("event", said.recv()).await.unwrap().unwrap(), read("so long"));
}

#[tokio::test]
async fn a_circuit_nobody_reads_holds_the_link_off_and_loses_nothing() {
    let up = ax25_up();
    let client = up.attach(0, 0, 0).await;
    drop(client);
    let filled = async || {
        for _ in 0..20 {
            while let Some(room) = up.link.room().unwrap() {
                room.send(text("x"));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    filled().await;
    let mut client = up.attach(0, 0, 0).await;
    for _ in 0..UP_CAPACITY {
        assert_eq!(client.reads().await, read("x"));
    }
}

#[tokio::test]
async fn a_disconnect_follows_what_was_written_and_the_client_reads_on_until_it_is_done() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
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
    assert_eq!(client.refused().await, (ErrorReason::Malformed, why));

    let mut client = up.attach(4, 0, 10).await;
    assert!(up.link.requests().is_empty(), "it is asked for once");
    up.link.finish(vec![text("bye")], Closed::Normal);
    assert_eq!(client.reads().await, read("bye"));
    client.closes(1, SHUTDOWN).await;
}

#[tokio::test]
async fn an_abort_passes_what_waits_and_every_control_before_it_is_answered() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    for _ in 0..session::DOWN_CAPACITY {
        client.writes(write("x"));
    }
    client.controls(Control::Set(paclen(64)));
    client.controls(Control::Abort(None));
    assert_eq!(up.aborted().await, None);
    assert_eq!(client.reads().await, no(OptionRefused::NotLive));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Aborted));
    up.link.finish(vec![text("heard")], Closed::Normal);
    assert_eq!(client.reads().await, read("heard"));
    client.closes(1, Cause::Local(Local::Aborted)).await;
}

#[tokio::test]
async fn an_abort_cuts_a_disconnect_short() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    client.controls(Control::Disconnect(None));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    client.controls(Control::Abort(None));
    assert_eq!(up.aborted().await, None);
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Aborted));
    up.link.send_closed(Closed::Normal);
    client.closes(1, Cause::Local(Local::Aborted)).await;
}

#[tokio::test]
async fn a_link_that_ended_first_says_why_whatever_the_client_asks_afterwards() {
    let up = ax25_up();
    let mut client = up.attach(0, 0, 0).await;
    let Up { circuit: _circuit, link, retentions: _retentions } = up;
    link.finish(vec![text("a"), text("b"), text("c")], Closed::Normal);
    tokio::time::sleep(Duration::from_millis(10)).await;
    client.controls(Control::Abort(None));
    let mut said = Vec::new();
    while let Some(event) = soon("event", client.said.recv()).await {
        said.push(event.unwrap());
    }
    assert_eq!(said.last(), Some(&AttachEvent::Event(1, Event::Closed(DISCONNECTED))));
    said.retain(|event| matches!(event, AttachEvent::Data(_)));
    assert_eq!(said, [read("a"), read("b"), read("c")]);
}

#[tokio::test]
async fn a_closed_circuit_is_kept_until_its_end_is_read_or_the_retention_period_is_over() {
    let Up { circuit, link, mut retentions } = ax25_up();
    link.finish(vec![text("unread")], Closed::Timeout);
    let held = Up { circuit, link: session::attach().0, retentions: mpsc::unbounded_channel().1 };
    let first = soon("retention", retentions.recv()).await.unwrap();
    let mut client = held.attach(0, 0, 0).await;
    let timed_out = Cause::Protocol(ax25::Ended::TimedOut);
    assert_eq!(client.reads().await, read("unread"));
    client.closes(1, timed_out.clone()).await;
    assert!(first.is_closed(), "a client came for it");
    let _second = soon("retention", retentions.recv()).await.unwrap();

    let mut client = held.attach(2, 0, 0).await;
    assert_eq!(client.reads().await, AttachEvent::Event(1, missed(4)));
    client.closes(2, timed_out).await;
    let mut client = held.attach(2, 2, 0).await;
    assert!(soon("end", client.said.recv()).await.is_none());
    let forgotten = held.try_attach(2, 2).await.err().unwrap();
    assert_eq!(status::reason(&forgotten), Some(ErrorReason::Forgotten));
}

#[tokio::test]
async fn a_closed_circuit_nobody_comes_for_is_forgotten() {
    let Up { circuit, link, mut retentions } = ax25_up();
    link.send_closed(Closed::Normal);
    soon("retention", retentions.recv()).await.unwrap().send(()).unwrap();
    soon("end", circuit.messages.closed()).await;
}

#[tokio::test]
async fn a_circuit_whose_client_is_reaped_disconnects_in_order_and_says_why() {
    let Up { circuit, link, retentions: _retentions } = ax25_up();
    let spare = Up { circuit, link, retentions: mpsc::unbounded_channel().1 };
    let mut client = spare.attach(0, 0, 0).await;
    client.writes(write("last words"));
    assert_eq!(spare.asked().await, sent(0xF0, "last words"));
    let Up { circuit, link, retentions } = spare;
    drop(circuit);
    let (other, _mailbox) = mailbox::<Ax25>(Number(2));
    let spare = Up { circuit: other, link, retentions };
    assert_eq!(spare.asked().await, Request::Disconnect(None));
    spare.says(text("wait"));
    assert_eq!(client.reads().await, read("wait"));
    spare.link.send_closed(Closed::Normal);
    client.closes(1, Cause::Local(Local::OwnerGone)).await;
}

#[tokio::test]
async fn a_rose_circuit_carries_qualified_data_resets_and_the_causes_of_its_clears() {
    let up = rose_up();
    let mut client = up.attach(0, 0, 0).await;
    client.writes(AttachRequest::Qualified(Bytes::from_static(b"\x01\x02")));
    assert_eq!(up.asked().await, Request::Qualified(Bytes::from_static(b"\x01\x02")));
    up.says(Received::Qualified(Bytes::from_static(b"\x03")));
    assert_eq!(client.reads().await, AttachEvent::Qualified(Bytes::from_static(b"\x03")));
    up.says(Received::Reset(Reset::Rose(Clear { cause: 5, diagnostic: 7 })));
    let reset = Event::Reset(rose::Cause { cause: 5, diagnostic: 7 });
    assert_eq!(client.reads().await, AttachEvent::Event(1, reset));
    client.controls(Control::Disconnect(Some(rose::Cause { cause: 0, diagnostic: 9 })));
    assert_eq!(up.asked().await, Request::Disconnect(Some(Clear { cause: 0, diagnostic: 9 })));
    assert_eq!(client.reads().await, AttachEvent::Response(Response::Disconnecting));
    up.link.send_closed(Closed::Cleared { cause: 0, diagnostic: 9, failed_at: None, local: true });
    let cause = rose::Cause { cause: 0, diagnostic: 9 };
    let cleared = rose::Cleared { cause, local: true, failed_at: None };
    client.closes(2, Cause::Protocol(cleared)).await;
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
    let mut client = up.attach(0, 0, 0).await;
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
        frames: session::Frames { sent: 9, again: 3, received: 8, rejects: 2, heard: Some(heard) },
        sending: session::Sending {
            round_trip: Some(Duration::from_secs(4)),
            window: 2,
            unsent: 1,
            unacknowledged: 2,
        },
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
        ..written
    };
    assert_eq!(figures, expected);
}

#[tokio::test]
async fn a_circuit_that_has_closed_keeps_its_figures_for_as_long_as_it_is_kept() {
    let up = ax25_up();
    let sent = session::Frames { sent: 5, ..session::Frames::default() };
    up.link.report_figures(session::Figures { frames: sent, ..session::Figures::default() });
    up.link.send_closed(Closed::Normal);
    let status = soon("status", up.circuit.status()).await.unwrap();
    assert_eq!(status.figures.frames_sent, 5);
}
