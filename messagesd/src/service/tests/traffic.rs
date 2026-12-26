// SPDX-License-Identifier: ISC

use jiff::civil::date;
use messagesd_client::traffic::{
    Act, Backlog, Claim, Claims, Disposition, Handled, Kind, Period, Radiogram, Report, Step, Tally,
};
use urf_config::{ForwardRemoteConfig, MailConfig};
use urf_mail::message::Type;
use urf_mail::message::testing::{NOW as STATION_NOW, entry};

use super::*;
use crate::test_util::served_with;

const ONE: message::Id = message::Id(1);

fn w1aw() -> Requester {
    Requester::Handler(who("W1AW"))
}

fn k1abc() -> Requester {
    Requester::Handler(who("K1ABC"))
}

fn sysop() -> Requester {
    Requester::Sysop(who("N7LEM"))
}

fn noted(kind: Kind, line: &str) -> Act {
    Act::Disposed(Disposition { kind, line: line.parse().unwrap() })
}

struct Board {
    served: Served,
}

impl Board {
    fn new() -> Self {
        Self { served: served() }
    }

    fn with_one() -> Self {
        let board = Self::new();
        assert_eq!(board.arrives(Type::Traffic, NOW), ONE);
        board
    }

    fn arrives(&self, kind: Type, created: Timestamp) -> message::Id {
        let new = new_message(kind, "KZ2X", "19147", "PHILADELPHIA 215 555", created);
        let store = &self.served.stores.messages;
        let id = store.create_message(new, "GREETINGS X BOB").unwrap();
        store.enqueue_and_mark_routed(id, vec![], created).unwrap();
        id
    }

    async fn does(&self, requester: Requester, act: Act) {
        self.served.client.traffic.record(ONE, &act, requester).await.unwrap();
    }

    async fn refused(&self, requester: Requester, act: Act) -> String {
        let reply = self.served.client.traffic.record(ONE, &act, requester).await;
        let error = reply.unwrap_err();
        assert!(matches!(error, Error::Refused(_)), "{error:?}");
        error.to_string()
    }

    async fn queue(&self) -> Vec<(u32, Option<Claim>, Option<Kind>)> {
        let waiting = self.served.client.traffic.waiting().await.unwrap();
        waiting.into_iter().map(|r| (r.entry.header.id.0, r.claim, r.last)).collect()
    }

    fn header(&self) -> message::Header {
        self.served.stores.messages.get_header(ONE).unwrap().unwrap()
    }
}

#[tokio::test]
async fn a_radiogram_is_claimed_disposed_of_and_done_and_each_step_is_kept() {
    let board = Board::with_one();
    let traffic = &board.served.client.traffic;
    let claim = Some(Claim { by: who("W1AW"), since: STATION_NOW });
    let radiogram = |claim, last| {
        let header = message::Header { body_length: 15, ..board.header() };
        vec![Radiogram { entry: entry("19147/1", header), claim, last }]
    };
    assert_eq!(traffic.waiting().await.unwrap(), radiogram(None, None));
    board.does(w1aw(), Act::Claimed).await;
    assert_eq!(traffic.waiting().await.unwrap(), radiogram(claim, None));
    let delivered = noted(Kind::Delivered, "by telephone");
    board.does(w1aw(), delivered.clone()).await;
    assert_eq!(traffic.waiting().await.unwrap(), radiogram(claim, Some(Kind::Delivered)));
    assert!(!board.header().done);
    board.does(w1aw(), Act::Done).await;
    assert_eq!(traffic.waiting().await.unwrap(), []);
    assert!(board.header().done);
    assert_eq!(board.header().status(), message::Status::Done);

    let step = |act| Step { at: STATION_NOW, handler: who("W1AW"), act };
    assert_eq!(
        traffic.steps(ONE, k1abc()).await.unwrap(),
        [step(Act::Claimed), step(delivered), step(Act::Done)]
    );
}

#[tokio::test]
async fn two_handlers_who_claim_at_once_get_one_claim_and_one_refusal() {
    let board = Board::with_one();
    let traffic = &board.served.client.traffic;
    let (first, second) = tokio::join!(
        traffic.record(ONE, &Act::Claimed, w1aw()),
        traffic.record(ONE, &Act::Claimed, k1abc()),
    );
    let claims = board.queue().await;
    let [(1, Some(claim), None)] = claims.as_slice() else { panic!("one claim: {claims:?}") };
    let refusal = match (first, second) {
        (Ok(()), Err(refusal)) => {
            assert_eq!(claim.by, who("W1AW"));
            refusal
        }
        (Err(refusal), Ok(())) => {
            assert_eq!(claim.by, who("K1ABC"));
            refusal
        }
        answers => panic!("one claim and one refusal: {answers:?}"),
    };
    assert_eq!(refusal.to_string(), format!("message 1 is claimed by {}", claim.by));
    assert_eq!(traffic.steps(ONE, w1aw()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn each_refusal_reaches_the_client_in_its_own_words() {
    let board = Board::with_one();
    let returned = || noted(Kind::Returned, "moved away");
    assert_eq!(board.refused(w1aw(), Act::Tagged).await, "message 1 is a radiogram already");
    assert_eq!(board.refused(w1aw(), Act::Unclaimed).await, "message 1 is not claimed");
    assert_eq!(board.refused(w1aw(), returned()).await, "message 1 is not claimed");
    board.does(w1aw(), Act::Claimed).await;
    assert_eq!(board.refused(k1abc(), Act::Claimed).await, "message 1 is claimed by W1AW");
    assert_eq!(board.refused(k1abc(), Act::Unclaimed).await, "message 1 is claimed by W1AW");
    assert_eq!(board.refused(k1abc(), returned()).await, "message 1 is claimed by W1AW");
    assert_eq!(board.refused(k1abc(), Act::Untagged).await, "message 1 is claimed by W1AW");
    assert_eq!(board.refused(w1aw(), Act::Done).await, "message 1 has no disposition yet");
    board.does(w1aw(), returned()).await;
    board.does(w1aw(), Act::Done).await;
    assert_eq!(board.refused(k1abc(), Act::Claimed).await, "message 1 is done");
    board.does(k1abc(), Act::Untagged).await;
    assert_eq!(board.refused(sysop(), Act::Claimed).await, "message 1 is not a radiogram");
}

#[tokio::test]
async fn only_a_handler_and_the_sysop_can_do_anything_to_a_radiogram() {
    let board = Board::with_one();
    for requester in [Requester::User(who("KZ2X")), Requester::Anonymous, Requester::Station] {
        for act in [Act::Untagged, Act::Claimed, Act::Unclaimed, Act::Done] {
            let refused = board.refused(requester, act).await;
            assert_eq!(refused, "only a traffic handler can do that", "{requester:?}");
        }
    }
    assert_eq!(board.queue().await, [(1, None, None)]);
}

#[tokio::test]
async fn the_sysop_unclaims_what_another_handler_claimed_and_its_disposition_stays() {
    let board = Board::with_one();
    board.does(w1aw(), Act::Claimed).await;
    board.does(w1aw(), noted(Kind::Forwarded, "to the EPA net")).await;
    board.does(sysop(), Act::Unclaimed).await;
    assert_eq!(board.queue().await, [(1, None, Some(Kind::Forwarded))]);
}

#[tokio::test]
async fn a_bulletin_that_is_tagged_is_in_the_queue_and_is_a_bulletin_again_when_it_is_untagged() {
    let board = Board::new();
    board.arrives(Type::Bulletin, NOW);
    let before = board.header();
    assert_eq!(board.queue().await, []);
    board.does(w1aw(), Act::Tagged).await;
    assert_eq!(board.header(), message::Header { msg_type: Type::Traffic, ..before.clone() });
    assert_eq!(board.queue().await, [(1, None, None)]);
    board.does(k1abc(), Act::Untagged).await;
    assert_eq!(board.header(), before);
    assert_eq!(board.queue().await, []);
}

#[tokio::test]
async fn traffic_that_is_untagged_and_was_never_anything_else_is_personal_mail() {
    let board = Board::with_one();
    board.does(w1aw(), Act::Untagged).await;
    assert_eq!(board.header().msg_type, Type::Personal);
}

#[tokio::test]
async fn a_handler_cannot_tag_mail_that_they_may_not_read() {
    let board = Board::new();
    board.arrives(Type::Personal, NOW);
    assert_eq!(board.refused(w1aw(), Act::Tagged).await, "message 1 is not this user's");
    board.does(sysop(), Act::Tagged).await;
    assert_eq!(board.queue().await, [(1, None, None)]);
}

#[tokio::test]
async fn the_queue_has_the_traffic_that_waits_here_and_no_other_oldest_first() {
    let board = Board::new();
    let store = &board.served.stores.messages;
    let hours_ago = |hours| NOW - SignedDuration::from_hours(hours);
    let waits = board.arrives(Type::Traffic, hours_ago(1));
    let queued = board.arrives(Type::Traffic, NOW);
    let forwarded = board.arrives(Type::Traffic, NOW);
    let killed = board.arrives(Type::Traffic, NOW);
    let held = board.arrives(Type::Traffic, NOW);
    board.arrives(Type::Personal, NOW);
    let older = board.arrives(Type::Traffic, hours_ago(2));
    let unrouted = new_message(Type::Traffic, "KZ2X", "19147", "Not routed yet", NOW);
    store.create_message(unrouted, "").unwrap();
    store.enqueue_for_remotes(queued, vec![partner("W1AW")], NOW).unwrap();
    store.enqueue_for_remotes(forwarded, vec![partner("W1AW")], NOW).unwrap();
    store.confirm_sent(forwarded, &partner("W1AW"), NOW).unwrap();
    store.kill_message(killed).unwrap();
    store.hold_message(held).unwrap();
    assert_eq!(board.queue().await, [(older.0, None, None), (waits.0, None, None)]);
    let refused = board.served.client.traffic.record(queued, &Act::Claimed, w1aw()).await;
    assert_eq!(refused.unwrap_err().to_string(), "message 2 is not waiting here for a handler");
}

#[tokio::test]
async fn traffic_to_an_internet_address_waits_for_the_gateway_and_not_for_a_handler() {
    let board = Board::new();
    let store = &board.served.stores.messages;
    let new = message::New {
        dst: message::Destination::Email("bob@example.com".parse().unwrap()),
        ..new_message(Type::Traffic, "KZ2X", "K1ABC", "PHILADELPHIA 215 555", NOW)
    };
    let id = store.create_message(new, "GREETINGS X BOB").unwrap();
    store.enqueue_and_mark_routed(id, vec![], NOW).unwrap();
    assert_eq!(board.queue().await, []);
}

#[tokio::test]
async fn a_bulletin_that_was_forwarded_before_it_was_tagged_waits_here_for_a_handler() {
    let board = Board::new();
    board.arrives(Type::Bulletin, NOW);
    let store = &board.served.stores.messages;
    let before = STATION_NOW - SignedDuration::from_hours(1);
    store.enqueue_for_remotes(ONE, vec![partner("W1AW")], before).unwrap();
    store.confirm_sent(ONE, &partner("W1AW"), before).unwrap();
    board.does(w1aw(), Act::Tagged).await;
    assert_eq!(board.queue().await, [(1, None, None)]);
}

#[tokio::test]
async fn a_reroute_leaves_a_radiogram_that_is_claimed_or_done_where_it_is() {
    let board = Board::with_one();
    let store = &board.served.stores.messages;
    let done = board.arrives(Type::Traffic, NOW);
    let unclaimed = board.arrives(Type::Traffic, NOW);
    board.does(w1aw(), Act::Claimed).await;
    store.mark_done(done).unwrap();
    assert_eq!(store.unroute_unsent().unwrap(), [unclaimed]);
    assert_eq!(board.queue().await.len(), 1);
}

#[tokio::test]
async fn a_reroute_leaves_a_claimed_radiogram_that_is_on_hold_where_it_is() {
    let route = ForwardRemoteConfig {
        to_calls: vec![urf_mail::message::testing::recipient("19147")],
        ..ForwardRemoteConfig::new(partner("W1AW"))
    };
    let partners = vec![route];
    let mail = MailConfig { forward_remotes: partners.clone(), ..MailConfig::default() };
    let board = Board { served: served_with(mail) };
    assert_eq!(board.arrives(Type::Traffic, NOW), ONE);
    let store = &board.served.stores.messages;
    board.does(k1abc(), Act::Claimed).await;
    store.hold_message(ONE).unwrap();
    assert_eq!(board.served.client.forward(&partners).reroute().await.unwrap(), 0);
    store.unhold_message(ONE, NOW).unwrap();
    assert_eq!(store.pending_for_remote(&partner("W1AW")).unwrap(), []);
    let claim = Claim { by: who("K1ABC"), since: STATION_NOW };
    assert_eq!(board.queue().await, [(1, Some(claim), None)]);
}

#[tokio::test]
async fn a_report_counts_a_radiogram_that_housekeeping_has_removed() {
    let board = Board::with_one();
    let store = &board.served.stores.messages;
    let waits = board.arrives(Type::Traffic, STATION_NOW - SignedDuration::from_hours(1));
    let claimed = board.arrives(Type::Traffic, STATION_NOW);
    board.does(w1aw(), Act::Claimed).await;
    board.does(w1aw(), noted(Kind::Delivered, "by telephone")).await;
    board.does(w1aw(), Act::Done).await;
    board.served.client.traffic.record(claimed, &Act::Claimed, k1abc()).await.unwrap();
    let day = date(2023, 11, 14);
    let period = Period::new(day, day).unwrap();
    let expected = Report {
        unclaimed: Some(Backlog { count: 1, oldest: STATION_NOW - SignedDuration::from_hours(1) }),
        claims: vec![Claims {
            handler: who("K1ABC"),
            backlog: Backlog { count: 1, oldest: STATION_NOW },
        }],
        period,
        received: 3,
        forwarded: 0,
        done: Tally { delivered: 1, ..Tally::default() },
        handlers: vec![
            Handled {
                handler: who("K1ABC"),
                claimed: 1,
                unclaimed: 0,
                done: 0,
                noted: Tally::default(),
            },
            Handled {
                handler: who("W1AW"),
                claimed: 1,
                unclaimed: 0,
                done: 1,
                noted: Tally { delivered: 1, ..Tally::default() },
            },
        ],
    };
    let traffic = &board.served.client.traffic;
    assert_eq!(traffic.report(period).await.unwrap(), expected);

    store.kill_message(ONE).unwrap();
    store.run_housekeeping(SignedDuration::from_hours(24), STATION_NOW).unwrap();
    assert_eq!(store.get_header(ONE).unwrap(), None);
    assert_eq!(traffic.report(period).await.unwrap(), expected);
    assert_eq!(waits, message::Id(2));
}

#[tokio::test]
async fn an_id_that_a_removed_radiogram_had_is_not_given_out_again() {
    let board = Board::with_one();
    let store = &board.served.stores.messages;
    store.kill_message(ONE).unwrap();
    store.run_housekeeping(SignedDuration::from_hours(24), STATION_NOW).unwrap();
    assert_eq!(
        store.set_next_id(ONE).unwrap_err().to_string(),
        "next id 1 is not past the highest id in use, 1"
    );
}

#[tokio::test]
async fn a_radiograms_text_steps_and_header_are_for_handlers_and_the_sysop() {
    let board = Board::with_one();
    let Served { client, .. } = &board.served;
    let at = name("19147/1");
    for requester in [w1aw(), sysop()] {
        assert_eq!(client.messages.read_body(ONE, requester).await.unwrap(), "GREETINGS X BOB");
        assert_eq!(client.traffic.steps(at.clone(), requester).await.unwrap(), []);
    }
    for requester in
        [Requester::User(who("KZ2X")), Requester::User(who("W2XYZ")), Requester::Anonymous]
    {
        let refused = client.messages.read_body(ONE, requester).await.unwrap_err();
        assert_eq!(refused.to_string(), "message 1 is not this user's");
        let refused = client.traffic.steps(at.clone(), requester).await.unwrap_err();
        assert_eq!(refused.to_string(), "message 1 is not this user's");
    }
}

#[tokio::test]
async fn the_steps_of_a_bulletin_that_was_tagged_are_for_handlers_although_anyone_reads_it() {
    let board = Board::new();
    board.arrives(Type::Bulletin, NOW);
    for act in [Act::Tagged, Act::Claimed, noted(Kind::Rejected, "not a radiogram"), Act::Untagged]
    {
        board.does(w1aw(), act).await;
    }
    let Served { client, .. } = &board.served;
    assert_eq!(client.traffic.steps(ONE, w1aw()).await.unwrap().len(), 4);
    let reader = Requester::User(who("W2XYZ"));
    assert_eq!(client.messages.read_body(ONE, reader).await.unwrap(), "GREETINGS X BOB");
    let refused = client.traffic.steps(ONE, reader).await.unwrap_err();
    assert_eq!(refused.to_string(), "only a traffic handler can do that");
}

#[test]
fn a_malformed_request_about_traffic_is_refused_with_the_field_at_fault() {
    let Raw { runtime, channel } = raw(socket());
    let mut traffic = v1::traffic_client::TrafficClient::new(channel);
    let claim = v1::RecordActRequest {
        message: Some(wire::reference(&ONE.into())),
        act: Some(wire::traffic::act(&Act::Claimed)),
        requester: Some(wire::requester(w1aw())),
    };
    for (request, why) in [
        (v1::RecordActRequest { message: None, ..claim.clone() }, "message: is absent"),
        (v1::RecordActRequest { act: None, ..claim.clone() }, "act: is absent"),
        (v1::RecordActRequest { requester: None, ..claim }, "requester: is absent"),
    ] {
        let reply = runtime.block_on(traffic.record_act(Request::new(request)));
        assert_eq!(refused(reply), why);
    }
    let steps = v1::ListStepsRequest { message: None, requester: None };
    let reply = runtime.block_on(traffic.list_steps(Request::new(steps)));
    assert_eq!(refused(reply), "message: is absent");
    let reply =
        runtime.block_on(traffic.make_report(Request::new(v1::MakeReportRequest { period: None })));
    assert_eq!(refused(reply), "period: is absent");
}
