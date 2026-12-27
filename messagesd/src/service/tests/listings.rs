// SPDX-License-Identifier: ISC

use bstr::BString;
use messagesd_client::message::{Category, Scope, Sequence, SequenceMark};
use urf_config::{MailConfig, MailFilterConfig};
use urf_mail::Caller;
use urf_mail::message::testing::{self, NOW as STATION_NOW};

use super::*;
use crate::store::Stores;
use crate::test_util::served_with;

struct Reader {
    messages: store::Handle,
    stores: Stores,
    scope: Scope,
}

impl Reader {
    fn new(requester: Requester) -> Self {
        let Served { client, stores } = served();
        let scope = Scope { requester, killed: false };
        Self { messages: client.messages, stores, scope }
    }

    fn user(call: &str) -> Self {
        Self::new(Requester::User(who(call)))
    }

    fn sysop(call: &str) -> Self {
        Self::new(Requester::Sysop(who(call)))
    }

    fn seed(&self, kind: message::Type, from: &str, to: &str, subject: &str) -> message::Id {
        self.seed_at(kind, from, (to, ""), subject)
    }

    fn seed_at(
        &self,
        kind: message::Type,
        from: &str,
        (to, at): (&str, &str),
        subject: &str,
    ) -> message::Id {
        let new = message::New {
            dst: urf_mail::message::testing::station(to, at),
            ..new_message(kind, from, to, subject, STATION_NOW)
        };
        self.stores.messages.create_message(new, "body").unwrap()
    }

    async fn select(&self, which: &Selection) -> Vec<message::Entry> {
        let scope = Scope { killed: which.killed(), ..self.scope.clone() };
        self.messages.select(which, &scope).await.unwrap()
    }

    async fn subjects(&self, which: &Selection) -> Vec<BString> {
        let entries = self.select(which).await;
        entries.iter().map(|entry| entry.header.subject.as_bstr().to_owned()).collect()
    }
}

#[tokio::test]
async fn a_listing_of_no_messages_is_empty() {
    let reader = Reader::user("N7LEM");
    assert_eq!(reader.select(&Selection::All).await, []);
}

#[tokio::test]
async fn a_listing_of_all_has_the_personal_messages_and_the_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Weather");
    assert_eq!(reader.subjects(&Selection::All).await, ["Hello", "Weather"]);
}

#[tokio::test]
async fn a_listing_of_the_last_three_has_the_newest_three_in_order() {
    let reader = Reader::user("N7LEM");
    for i in 0..5 {
        reader.seed(message::Type::Bulletin, "W1AW", "WX", &format!("msg {i}"));
    }
    let last = Selection::Last(3, Box::new(Selection::All));
    assert_eq!(reader.subjects(&last).await, ["msg 2", "msg 3", "msg 4"]);
}

#[tokio::test]
async fn a_listing_of_ones_own_has_what_is_addressed_to_the_user() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "For me");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Not mine");
    assert_eq!(reader.subjects(&Selection::Mine).await, ["For me"]);
}

#[tokio::test]
async fn mail_reaches_the_operator_whatever_ssid_they_arrive_on() {
    let reader = Reader::user("N7LEM-7");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "For me");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Not mine");
    assert_eq!(
        reader.subjects(&Selection::Mine).await,
        ["For me"],
        "an SSID says which station an operator called from, not who they are"
    );
}

#[tokio::test]
async fn someone_elses_personal_message_is_neither_shown_nor_listed() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");
    reader.seed(message::Type::Personal, "N7LEM", "K1ABC", "Mine out");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Mine in");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "WW"), "Weather");

    let read = reader.messages.read(&name("K1ABC/1"), reader.scope.requester).await;
    assert!(matches!(read, Err(Error::Refused(Refusal::NotYours(message::Id(1))))), "{read:?}");
    assert_eq!(reader.subjects(&Selection::All).await, ["Mine out", "Mine in", "Weather"]);
    assert_eq!(reader.subjects(&Selection::To(testing::recipient("K1ABC"))).await, ["Mine out"]);
    assert_eq!(
        reader.subjects(&Selection::From(testing::sender("W1AW"))).await,
        ["Mine in", "Weather"]
    );
    assert_eq!(reader.subjects(&Selection::At(message::At::new("WW").unwrap())).await, ["Weather"]);
}

async fn with_a_letter_held_for_kz2x() -> Served {
    let filters = MailFilterConfig {
        hold: urf_config::MailPatterns { to: vec!["KZ2X".into()], ..Default::default() },
        ..Default::default()
    };
    let served = served_with(MailConfig { filters, ..Default::default() });
    let letter = Delivery { dst: testing::station("KZ2X", ""), ..delivery("Lunch", "noon") };
    let submitted = served.client.messages.submit(Caller::Proved, letter).await.unwrap();
    assert_eq!(submitted, Accepted::Held(message::Id(1)));
    served
}

#[tokio::test]
async fn a_message_held_for_its_addressee_is_read_and_listed_by_them_once_it_is_released() {
    let Served { client, .. } = with_a_letter_held_for_kz2x().await;
    let messages = &client.messages;
    let kz2x = who("KZ2X");
    let addressee = Requester::User(kz2x);
    let sender = Requester::User(who("N7LEM"));
    let sysop = Requester::Sysop(who("W1AW"));
    let to_kz2x = Selection::To(testing::recipient("KZ2X"));
    let listed = async |requester| {
        let scope = Scope { requester, killed: false };
        ids(&messages.select(&to_kz2x, &scope).await.unwrap())
    };
    let personal = async || ids(&messages.list_for_user(&kz2x, message::Id(0), 100).await.unwrap());
    let letter = name("KZ2X/1");

    assert_eq!(listed(addressee).await, [] as [u32; 0]);
    assert_eq!(personal().await, [] as [u32; 0]);
    assert_eq!(messages.count_new_for(&kz2x).await.unwrap(), 0);
    let read = messages.read(&letter, addressee).await;
    assert!(matches!(read, Err(Error::Refused(Refusal::NotYours(message::Id(1))))), "{read:?}");
    for reader in [sender, sysop] {
        assert_eq!(listed(reader).await, [1], "{reader:?}");
        assert_eq!(messages.read(&letter, reader).await.unwrap().body, "noon", "{reader:?}");
    }

    messages.unhold_message(letter.clone(), sysop).await.unwrap();
    assert_eq!(listed(addressee).await, [1]);
    assert_eq!(personal().await, [1]);
    assert_eq!(messages.count_new_for(&kz2x).await.unwrap(), 1);
    assert_eq!(messages.read(&letter, addressee).await.unwrap().body, "noon");
}

#[tokio::test]
async fn the_addressee_of_a_held_message_can_do_nothing_with_it_until_it_is_released() {
    let Served { client, stores } = with_a_letter_held_for_kz2x().await;
    let messages = &client.messages;
    let addressee = Requester::User(who("KZ2X"));
    let sender = Requester::User(who("N7LEM"));
    let sysop = Requester::Sysop(who("W1AW"));
    let letter = name("KZ2X/1");
    let header = || stores.messages.get_header(message::Id(1)).unwrap().unwrap();
    let not_theirs = |reply: Result<(), Error>| {
        assert_eq!(reply.unwrap_err().to_string(), "message 1 is not this user's");
    };
    let held = header();

    not_theirs(messages.kill_message(letter.clone(), addressee).await);
    not_theirs(messages.mark_read(letter.clone(), STATION_NOW, addressee).await);
    not_theirs(messages.mark_unread(letter.clone(), addressee).await);
    assert_eq!(header(), held);

    messages.kill_message(letter.clone(), sender).await.unwrap();
    assert!(header().killed);
    not_theirs(messages.unkill_message(letter.clone(), addressee).await);
    messages.unkill_message(letter.clone(), sender).await.unwrap();
    assert_eq!(header(), held);

    messages.unhold_message(letter.clone(), sysop).await.unwrap();
    messages.mark_read(letter.clone(), STATION_NOW, addressee).await.unwrap();
    assert_eq!(header().read_at, Some(STATION_NOW));
    messages.kill_message(letter, addressee).await.unwrap();
    assert!(header().killed);
}

#[tokio::test]
async fn a_held_bulletin_is_in_no_listing_of_its_category_until_it_is_released() {
    let reader = Reader::new(Requester::Anonymous);
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    let snow = reader.seed(message::Type::Bulletin, "W1AW", "WX", "Snow");
    let spot = reader.seed(message::Type::Bulletin, "W1AW", "DX", "A spot");
    let messages = &reader.messages;
    for held in [snow, spot] {
        messages.hold_message(held, Requester::Station).await.unwrap();
    }
    let in_wx = async || ids(&messages.list_bulletins("WX", message::Id(0), 100).await.unwrap());
    let listed =
        async || header_ids(&messages.bulletins_since(STATION_NOW, message::Id(0)).await.unwrap());
    let categories = async || -> Vec<(String, usize, u32)> {
        let categories = messages.categories(None).await.unwrap();
        categories.iter().map(|c| (c.name.to_string(), c.count, c.high.get())).collect()
    };

    assert_eq!(in_wx().await, [1]);
    assert_eq!(listed().await, [1]);
    assert_eq!(categories().await, [("WX".to_owned(), 1, 1)]);
    assert_eq!(reader.subjects(&Selection::All).await, ["Rain"]);
    let read = messages.read(&name("WX/2"), Requester::Anonymous).await;
    assert!(matches!(read, Err(Error::Refused(Refusal::NotYours(message::Id(2))))), "{read:?}");

    messages.unhold_message(snow, Requester::Station).await.unwrap();
    assert_eq!(in_wx().await, [1, 2]);
    assert_eq!(listed().await, [1, 2]);
    assert_eq!(categories().await, [("WX".to_owned(), 2, 2)]);
    assert_eq!(messages.read(&name("WX/2"), Requester::Anonymous).await.unwrap().body, "body");
}

#[tokio::test]
async fn the_sysop_reads_and_lists_everything() {
    let reader = Reader::sysop("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");

    let read = reader.messages.read(&name("K1ABC/1"), reader.scope.requester).await.unwrap();
    assert_eq!(read.body, "body");
    assert_eq!(reader.subjects(&Selection::All).await, ["Theirs"]);
    assert_eq!(reader.subjects(&Selection::To(testing::recipient("K1ABC"))).await, ["Theirs"]);
}

#[tokio::test]
async fn a_killed_message_is_listed_by_status_k_and_by_nothing_else() {
    let reader = Reader::sysop("N7LEM");
    let kept = reader.seed(message::Type::Personal, "VK2DOT", "W1AW", "Kept");
    let killed = reader.seed(message::Type::Personal, "VK2DOT", "W1AW", "Killed");
    reader.messages.kill_message(killed, reader.scope.requester).await.unwrap();

    assert_eq!((kept, killed), (message::Id(1), message::Id(2)));
    let status_k = Selection::Status(message::Status::Killed);
    assert_eq!(ids(&reader.select(&status_k).await), [2]);
    assert_eq!(ids(&reader.select(&Selection::All).await), [1]);
}

#[tokio::test]
async fn nothing_is_found_in_the_sent_area_of_another_but_by_the_sysop() {
    let reader = Reader::user("KZ2X");
    reader.seed(message::Type::Bulletin, "N7LEM", "WX", "Rain");
    let messages = &reader.messages;
    let sent = name("N7LEM/SENT/1");
    let user = reader.scope.requester;
    let read = messages.read(&sent, user).await;
    assert!(matches!(&read, Err(Error::Refused(Refusal::NoneAt(at))) if *at == sent), "{read:?}");
    assert_eq!(messages.numbered(&sent.clone().into(), user).await.unwrap(), []);
    assert_eq!(messages.read(&name("WX/1"), user).await.unwrap().body, "body");

    let sysop = Requester::Sysop(who("KZ2X"));
    assert_eq!(messages.read(&sent, sysop).await.unwrap().body, "body");
    assert_eq!(messages.numbered(&sent.clone().into(), sysop).await.unwrap(), [sent]);
}

#[tokio::test]
async fn a_listing_of_a_category_has_its_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    reader.seed(message::Type::Bulletin, "W1AW", "DX", "DX spot");
    assert_eq!(
        reader.subjects(&Selection::Bulletins(Some(testing::recipient("WX")))).await,
        ["Rain"]
    );
}

#[tokio::test]
async fn a_listing_by_sender_has_what_that_sender_sent() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "From W1AW");
    reader.seed(message::Type::Personal, "K1ABC", "N7LEM", "From K1ABC");
    let entries = reader.select(&Selection::From(testing::sender("W1AW"))).await;
    let senders: Vec<BString> =
        entries.iter().map(|entry| entry.header.from.to_bstring()).collect();
    assert_eq!(senders, ["W1AW"]);
}

#[tokio::test]
async fn a_listing_by_addressee_has_what_that_addressee_was_sent() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "To me");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "To them");
    assert_eq!(reader.subjects(&Selection::To(testing::recipient("N7LEM"))).await, ["To me"]);
}

#[tokio::test]
async fn a_listing_by_the_at_field_has_what_is_addressed_there() {
    let reader = Reader::user("N7LEM");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "NOAM"), "At NOAM");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "EUR"), "At EUR");
    assert_eq!(
        reader.subjects(&Selection::At(message::At::new("NOAM").unwrap())).await,
        ["At NOAM"]
    );
}

#[tokio::test]
async fn a_reversed_listing_shows_the_newest_first() {
    let reader = Reader::user("K1ABC");
    for subject in ["first", "second", "third"] {
        reader.seed(message::Type::Personal, "K1ABC", "K1ABC", subject);
    }
    assert_eq!(reader.subjects(&Selection::All).await, ["first", "second", "third"]);
    let reversed = Selection::Reversed(Box::new(Selection::All));
    assert_eq!(reader.subjects(&reversed).await, ["third", "second", "first"]);
}

#[tokio::test]
async fn a_users_unread_personal_messages_are_counted() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Unread");
    assert_eq!(reader.messages.count_new_for(&who("N7LEM")).await.unwrap(), 1);
}

#[tokio::test]
async fn the_message_count_has_the_personal_messages_and_the_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Weather");
    assert_eq!(reader.messages.message_count().await.unwrap(), 2);
}

#[tokio::test]
async fn each_bulletin_category_is_named_with_how_much_is_in_it() {
    let reader = Reader::user("K1ABC");
    for (to, subject) in
        [("ALL", "a notice"), ("ALL", "another notice"), ("SALE", "a radio"), ("NOAM", "a net")]
    {
        reader.seed(message::Type::Bulletin, "W1AW", to, subject);
    }
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "hello");
    reader.messages.mark_shown(&name("ALL/1"), NOW, reader.scope.requester).await.unwrap();

    assert_eq!(
        reader.messages.categories(Some(&who("K1ABC"))).await.unwrap(),
        [("ALL", 2, 1, 1, 2), ("NOAM", 1, 1, 1, 1), ("SALE", 1, 1, 1, 1)].map(
            |(name, count, new, low, high)| Category {
                name: testing::recipient(name),
                count,
                new,
                low: message::Number::new(low).unwrap(),
                high: message::Number::new(high).unwrap(),
            }
        ),
        "categories come in order, personal mail is not one of them"
    );
}

#[tokio::test]
async fn a_user_marks_the_messages_they_may_read_and_lists_the_sequences() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Snow");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");
    let mark = async |name: &Name, which: &Selection, mark: SequenceMark| {
        reader.messages.mark_sequence(name, which, mark, &reader.scope).await.unwrap()
    };
    let new = async || ids(&reader.select(&Selection::New).await);
    let sequences = async || reader.messages.sequences(&who("N7LEM")).await.unwrap();
    let todo: Name = "todo".parse().unwrap();

    assert_eq!(sequences().await, []);
    assert_eq!(mark(&Name::seen(), &Selection::All, SequenceMark::Add).await, 2);
    assert_eq!(new().await, [] as [u32; 0]);
    assert_eq!(mark(&Name::seen(), &selected("WX/1"), SequenceMark::Delete).await, 1);
    assert_eq!(new().await, [1]);
    assert_eq!(mark(&todo, &Selection::All, SequenceMark::Add).await, 2);
    assert_eq!(new().await, [1], "only seen says what is new");
    assert_eq!(
        sequences().await,
        [
            Sequence { area: testing::area("WX"), name: Name::seen(), members: 1 },
            Sequence { area: testing::area("WX"), name: todo, members: 2 },
        ]
    );
}

#[tokio::test]
async fn a_message_shown_to_its_addressee_is_read_and_seen() {
    let reader = Reader::user("N7LEM");
    let id = reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello");
    reader.messages.mark_shown(&name("N7LEM/1"), NOW, reader.scope.requester).await.unwrap();
    let header = reader.messages.get_header(id, Requester::Station).await.unwrap();
    assert_eq!(header.read_at, Some(NOW));
    assert_eq!(ids(&reader.select(&Selection::New).await), [] as [u32; 0]);
}

#[tokio::test]
async fn a_bulletin_shown_is_seen_and_not_marked_read() {
    let reader = Reader::user("N7LEM");
    let id = reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    reader.messages.mark_shown(&name("WX/1"), NOW, reader.scope.requester).await.unwrap();
    let header = reader.messages.get_header(id, Requester::Station).await.unwrap();
    assert_eq!(header.read_at, None);
    assert_eq!(ids(&reader.select(&Selection::New).await), [] as [u32; 0]);
}

#[tokio::test]
async fn a_personal_message_shown_to_a_sysop_it_is_not_for_is_seen_and_stays_unread() {
    let reader = Reader::sysop("N7LEM");
    let id = reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");
    reader.messages.mark_shown(&name("K1ABC/1"), NOW, reader.scope.requester).await.unwrap();
    let header = reader.messages.get_header(id, Requester::Station).await.unwrap();
    assert_eq!(header.read_at, None);
    assert_eq!(ids(&reader.select(&Selection::New).await), [] as [u32; 0]);
}

#[tokio::test]
async fn a_message_sent_is_seen_by_its_sender_in_every_area_but_their_own() {
    let reader = Reader::user("N7LEM");
    let new_in = async |area: &str| {
        let area = Box::new(Selection::Area(testing::area(area)));
        ids(&reader.select(&Selection::And(area, Box::new(Selection::New))).await)
    };
    let to = |to: &str| Delivery { dst: testing::station(to, ""), ..delivery("Hello", "noon") };
    let submitted = [
        reader.messages.submit(Caller::Proved, to("K1ABC")).await.unwrap(),
        reader.messages.submit(Caller::Proved, to("N7LEM")).await.unwrap(),
    ];
    assert_eq!(submitted, [message::Id(1), message::Id(2)].map(Accepted::Stored));
    assert_eq!(new_in("K1ABC").await, [] as [u32; 0]);
    assert_eq!(new_in("N7LEM/SENT").await, [] as [u32; 0]);
    assert_eq!(new_in("N7LEM").await, [2]);
}
