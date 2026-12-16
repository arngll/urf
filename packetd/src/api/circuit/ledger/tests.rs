// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::wire::ax25;
use urf::wire::calls::{Ax25, Circuit};

use super::*;

const RESET: Event<Ax25> = Event::Reset(ax25::Restarted::Remote);
const SHUTDOWN: Cause<ax25::Ended> = Cause::Protocol(ax25::Ended::Shutdown);

fn missed(bytes: u64) -> Event<Ax25> {
    Event::Loss { cause: Cause::Local(Local::Detached), bytes: Some(bytes) }
}

fn having_read(read: u64, last_event: u64) -> Attach<Ax25> {
    Attach { circuit: Circuit::new(bytes::Bytes::new()), read, last_event }
}

fn open(events: Vec<(u64, Event<Ax25>)>) -> Resumed<Ax25> {
    Resumed::Open(events.into_iter().map(|(n, e)| AttachEvent::Event(n, e)).collect())
}

#[test]
fn what_a_lost_stream_took_is_counted_once_and_its_events_are_sent_again() {
    let mut ledger = Ledger::<Ax25>::new();
    assert_eq!(ledger.resume(&having_read(0, 0)).unwrap(), open(vec![]));
    ledger.deliver(100);
    assert_eq!(ledger.event(RESET), AttachEvent::Event(1, RESET));
    assert_eq!(
        ledger.resume(&having_read(40, 0)).unwrap(),
        open(vec![(1, RESET), (2, missed(60))])
    );
    assert_eq!(ledger.resume(&having_read(40, 1)).unwrap(), open(vec![(2, missed(60))]));
    ledger.deliver(10);
    assert_eq!(ledger.resume(&having_read(45, 2)).unwrap(), open(vec![(3, missed(5))]));
    assert_eq!(ledger.resume(&having_read(45, 3)).unwrap(), open(vec![]));
}

#[test]
fn closed_comes_after_the_loss_of_the_stream_that_carried_it() {
    let mut ledger = Ledger::<Ax25>::new();
    ledger.deliver(10);
    ledger.close(SHUTDOWN);
    ledger.close(Cause::Local(Local::PortDown));
    let closed = |n| Some(AttachEvent::Event(n, Event::Closed(SHUTDOWN)));
    assert_eq!(ledger.say_closed(), closed(1));
    assert_eq!(ledger.resume(&having_read(0, 0)).unwrap(), open(vec![(1, missed(10))]));
    let refused = ledger.resume(&having_read(0, 2)).unwrap_err();
    assert_eq!(refused.to_string(), "attach.last_event: 2 is not 0 to 1");
    assert_eq!(ledger.say_closed(), closed(2));
    assert_eq!(ledger.resume(&having_read(0, 1)).unwrap(), open(vec![]));
    assert_eq!(ledger.say_closed(), closed(2));
    assert_eq!(ledger.resume(&having_read(0, 2)), Ok(Resumed::Over));
}

#[test]
fn a_client_cannot_have_read_what_it_was_not_sent() {
    let mut ledger = Ledger::<Ax25>::new();
    ledger.deliver(10);
    let _ = ledger.event(RESET);
    let refused = |ledger: &mut Ledger<Ax25>, read, last_event| {
        ledger.resume(&having_read(read, last_event)).unwrap_err().field().to_owned()
    };
    assert_eq!(refused(&mut ledger, 11, 0), "attach.read");
    assert_eq!(refused(&mut ledger, 0, 2), "attach.last_event");
    assert_eq!(ledger.resume(&having_read(4, 1)).unwrap(), open(vec![(2, missed(6))]));
    assert_eq!(refused(&mut ledger, 5, 2), "attach.read");
    assert_eq!(refused(&mut ledger, 4, 0), "attach.last_event");
}

#[derive(Debug, Clone)]
enum Step {
    Data(usize),
    Reset,
    Lost { reads: usize },
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (1usize..300).prop_map(Step::Data),
        1 => Just(Step::Reset),
        2 => (0usize..6).prop_map(|reads| Step::Lost { reads }),
    ]
}

#[derive(Default)]
struct Client {
    read: u64,
    told: u64,
    last_event: u64,
    resets: usize,
    closed: bool,
}

impl Client {
    fn reads(&mut self, said: AttachEvent<Ax25>) {
        match said {
            AttachEvent::Data(data) => self.read += data.len() as u64,
            AttachEvent::Event(number, event) => {
                assert_eq!(number, self.last_event + 1, "every event in order");
                assert!(!self.closed, "nothing follows Closed");
                self.last_event = number;
                match event {
                    Event::Loss { bytes, .. } => self.told += bytes.unwrap(),
                    Event::Reset(_) => self.resets += 1,
                    Event::Closed(_) => self.closed = true,
                }
            }
            other => panic!("not from the ledger: {other:?}"),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_client_that_reads_closed_has_read_or_been_told_of_everything(
        steps in prop::collection::vec(step(), 0..40),
        closing in prop::collection::vec(0usize..4, 0..4),
    ) {
        let mut ledger = Ledger::<Ax25>::new();
        let mut client = Client::default();
        let mut stream = VecDeque::new();
        let (mut sent, mut resets) = (0, 0);
        let resume = |ledger: &mut Ledger<Ax25>, client: &Client| {
            match ledger.resume(&having_read(client.read, client.last_event)).unwrap() {
                Resumed::Open(again) => VecDeque::from(again),
                Resumed::Over => panic!("not read"),
            }
        };
        for step in steps {
            match step {
                Step::Data(length) => {
                    ledger.deliver(length);
                    sent += length as u64;
                    stream.push_back(AttachEvent::Data(vec![0; length].into()));
                }
                Step::Reset => {
                    resets += 1;
                    stream.push_back(ledger.event(RESET));
                }
                Step::Lost { reads } => {
                    let reads = reads.min(stream.len());
                    stream.drain(..reads).for_each(|said| client.reads(said));
                    stream = resume(&mut ledger, &client);
                }
            }
        }
        ledger.close(SHUTDOWN);
        stream.extend(ledger.say_closed());
        for reads in closing {
            let reads = reads.min(stream.len() - 1);
            stream.drain(..reads).for_each(|said| client.reads(said));
            stream = resume(&mut ledger, &client);
            stream.extend(ledger.say_closed());
        }
        stream.into_iter().for_each(|said| client.reads(said));
        prop_assert!(client.closed);
        prop_assert_eq!(client.read + client.told, sent);
        prop_assert_eq!(client.resets, resets);
        prop_assert_eq!(
            ledger.resume(&having_read(client.read, client.last_event)),
            Ok(Resumed::Over)
        );
    }
}
