// SPDX-License-Identifier: ISC

use messagesd_client::message::{Category, Scope, Sequence, SequenceMark};
use urf::mail::message::testing::{self, NOW as STATION_NOW};

use super::*;

struct Reader {
    messages: store::Handle,
    scope: Scope,
}

impl Reader {
    fn new(requester: Requester) -> Self {
        let Served { client, .. } = served();
        Self { messages: client.messages, scope: Scope { requester, killed: false } }
    }

    fn user(call: &str) -> Self {
        Self::new(Requester::User(who(call)))
    }

    fn sysop(call: &str) -> Self {
        Self::new(Requester::Sysop(who(call)))
    }

    async fn seed(&self, kind: message::Type, from: &str, to: &str, subject: &str) -> message::Id {
        self.seed_at(kind, from, (to, ""), subject).await
    }

    async fn seed_at(
        &self,
        kind: message::Type,
        from: &str,
        (to, at): (&str, &str),
        subject: &str,
    ) -> message::Id {
        let new = message::New {
            dst: urf::mail::message::testing::station(to, at),
            ..new_message(kind, from, to, subject, STATION_NOW)
        };
        self.messages.create_message(new, "body").await.unwrap()
    }

    async fn select(&self, which: &Selection) -> Vec<message::Entry> {
        let scope = Scope { killed: which.killed(), ..self.scope.clone() };
        self.messages.select(which, &scope).await.unwrap()
    }

    async fn subjects(&self, which: &Selection) -> Vec<String> {
        self.select(which).await.into_iter().map(|entry| entry.header.subject).collect()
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
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello").await;
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Weather").await;
    assert_eq!(reader.subjects(&Selection::All).await, ["Hello", "Weather"]);
}

#[tokio::test]
async fn a_listing_of_the_last_three_has_the_newest_three_in_order() {
    let reader = Reader::user("N7LEM");
    for i in 0..5 {
        reader.seed(message::Type::Bulletin, "W1AW", "WX", &format!("msg {i}")).await;
    }
    let last = Selection::Last(3, Box::new(Selection::All));
    assert_eq!(reader.subjects(&last).await, ["msg 2", "msg 3", "msg 4"]);
}

#[tokio::test]
async fn a_listing_of_ones_own_has_what_is_addressed_to_the_user() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "For me").await;
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Not mine").await;
    assert_eq!(reader.subjects(&Selection::Mine).await, ["For me"]);
}

#[tokio::test]
async fn mail_reaches_the_operator_whatever_ssid_they_arrive_on() {
    let reader = Reader::user("N7LEM-7");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "For me").await;
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Not mine").await;
    assert_eq!(
        reader.subjects(&Selection::Mine).await,
        ["For me"],
        "an SSID says which station an operator called from, not who they are"
    );
}

#[tokio::test]
async fn someone_elses_personal_message_is_neither_shown_nor_listed() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs").await;
    reader.seed(message::Type::Personal, "N7LEM", "K1ABC", "Mine out").await;
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Mine in").await;
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "WW"), "Weather").await;

    let read = reader.messages.read(&name("K1ABC/1"), reader.scope.requester).await.unwrap();
    assert_eq!(read, store::Read::NotYours);
    assert_eq!(reader.subjects(&Selection::All).await, ["Mine out", "Mine in", "Weather"]);
    assert_eq!(reader.subjects(&Selection::To("K1ABC".into())).await, ["Mine out"]);
    assert_eq!(reader.subjects(&Selection::From("W1AW".into())).await, ["Mine in", "Weather"]);
    assert_eq!(reader.subjects(&Selection::At(message::At::new("WW").unwrap())).await, ["Weather"]);
}

#[tokio::test]
async fn the_sysop_reads_and_lists_everything() {
    let reader = Reader::sysop("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs").await;

    let read = reader.messages.read(&name("K1ABC/1"), reader.scope.requester).await.unwrap();
    let store::Read::Message(content) = read else { panic!("{read:?}") };
    assert_eq!(content.body, "body");
    assert_eq!(reader.subjects(&Selection::All).await, ["Theirs"]);
    assert_eq!(reader.subjects(&Selection::To("K1ABC".into())).await, ["Theirs"]);
}

#[tokio::test]
async fn a_killed_message_is_listed_by_status_k_and_by_nothing_else() {
    let reader = Reader::sysop("N7LEM");
    let kept = reader.seed(message::Type::Personal, "VK2DOT", "W1AW", "Kept").await;
    let killed = reader.seed(message::Type::Personal, "VK2DOT", "W1AW", "Killed").await;
    let answer = reader.messages.kill_message(killed, reader.scope.requester).await.unwrap();
    assert_eq!(answer, store::KillResult::Killed);

    assert_eq!((kept, killed), (message::Id(1), message::Id(2)));
    let status_k = Selection::Status(message::Status::Killed);
    assert_eq!(ids(&reader.select(&status_k).await), [2]);
    assert_eq!(ids(&reader.select(&Selection::All).await), [1]);
}

#[tokio::test]
async fn nothing_is_found_in_the_sent_area_of_another_but_by_the_sysop() {
    let reader = Reader::user("KZ2X");
    reader.seed(message::Type::Bulletin, "N7LEM", "WX", "Rain").await;
    let messages = &reader.messages;
    let sent = name("N7LEM/SENT/1");
    let user = reader.scope.requester;
    assert_eq!(messages.read(&sent, user).await.unwrap(), store::Read::NotFound);
    assert_eq!(messages.numbered(&sent.clone().into(), user).await.unwrap(), []);
    let read = messages.read(&name("WX/1"), user).await.unwrap();
    assert!(matches!(read, store::Read::Message(_)), "{read:?}");

    let sysop = Requester::Sysop(who("KZ2X"));
    let read = messages.read(&sent, sysop).await.unwrap();
    assert!(matches!(read, store::Read::Message(_)), "{read:?}");
    assert_eq!(messages.numbered(&sent.clone().into(), sysop).await.unwrap(), [sent]);
}

#[tokio::test]
async fn a_listing_of_a_category_has_its_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain").await;
    reader.seed(message::Type::Bulletin, "W1AW", "DX", "DX spot").await;
    assert_eq!(reader.subjects(&Selection::Bulletins(Some("WX".into()))).await, ["Rain"]);
}

#[tokio::test]
async fn a_listing_by_sender_has_what_that_sender_sent() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "From W1AW").await;
    reader.seed(message::Type::Personal, "K1ABC", "N7LEM", "From K1ABC").await;
    let entries = reader.select(&Selection::From("W1AW".into())).await;
    let senders: Vec<String> = entries.iter().map(|entry| entry.header.from.to_string()).collect();
    assert_eq!(senders, ["W1AW"]);
}

#[tokio::test]
async fn a_listing_by_addressee_has_what_that_addressee_was_sent() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "To me").await;
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "To them").await;
    assert_eq!(reader.subjects(&Selection::To("N7LEM".into())).await, ["To me"]);
}

#[tokio::test]
async fn a_listing_by_the_at_field_has_what_is_addressed_there() {
    let reader = Reader::user("N7LEM");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "NOAM"), "At NOAM").await;
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "EUR"), "At EUR").await;
    assert_eq!(
        reader.subjects(&Selection::At(message::At::new("NOAM").unwrap())).await,
        ["At NOAM"]
    );
}

#[tokio::test]
async fn a_reversed_listing_shows_the_newest_first() {
    let reader = Reader::user("K1ABC");
    for subject in ["first", "second", "third"] {
        reader.seed(message::Type::Personal, "K1ABC", "K1ABC", subject).await;
    }
    assert_eq!(reader.subjects(&Selection::All).await, ["first", "second", "third"]);
    let reversed = Selection::Reversed(Box::new(Selection::All));
    assert_eq!(reader.subjects(&reversed).await, ["third", "second", "first"]);
}

#[tokio::test]
async fn a_users_unread_personal_messages_are_counted() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Unread").await;
    assert_eq!(reader.messages.count_new_for(&who("N7LEM")).await.unwrap(), 1);
}

#[tokio::test]
async fn the_message_count_has_the_personal_messages_and_the_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello").await;
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Weather").await;
    assert_eq!(reader.messages.message_count().await.unwrap(), 2);
}

#[tokio::test]
async fn each_bulletin_category_is_named_with_how_much_is_in_it() {
    let reader = Reader::user("K1ABC");
    for (to, subject) in
        [("ALL", "a notice"), ("ALL", "another notice"), ("SALE", "a radio"), ("NOAM", "a net")]
    {
        reader.seed(message::Type::Bulletin, "W1AW", to, subject).await;
    }
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "hello").await;
    reader.messages.mark_shown(&name("ALL/1"), NOW, reader.scope.requester).await.unwrap();

    assert_eq!(
        reader.messages.categories(Some(&who("K1ABC"))).await.unwrap(),
        [("ALL", 2, 1, 1, 2), ("NOAM", 1, 1, 1, 1), ("SALE", 1, 1, 1, 1)].map(
            |(name, count, new, low, high)| Category {
                name: name.into(),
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
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain").await;
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Snow").await;
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs").await;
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
    let id = reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello").await;
    reader.messages.mark_shown(&name("N7LEM/1"), NOW, reader.scope.requester).await.unwrap();
    let header = reader.messages.get_header(id, Requester::Station).await.unwrap().unwrap();
    assert_eq!(header.read_at, Some(NOW));
    assert_eq!(ids(&reader.select(&Selection::New).await), [] as [u32; 0]);
}

#[tokio::test]
async fn a_bulletin_shown_is_seen_and_not_marked_read() {
    let reader = Reader::user("N7LEM");
    let id = reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain").await;
    reader.messages.mark_shown(&name("WX/1"), NOW, reader.scope.requester).await.unwrap();
    let header = reader.messages.get_header(id, Requester::Station).await.unwrap().unwrap();
    assert_eq!(header.read_at, None);
    assert_eq!(ids(&reader.select(&Selection::New).await), [] as [u32; 0]);
}

#[tokio::test]
async fn a_personal_message_shown_to_a_sysop_it_is_not_for_is_seen_and_stays_unread() {
    let reader = Reader::sysop("N7LEM");
    let id = reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs").await;
    reader.messages.mark_shown(&name("K1ABC/1"), NOW, reader.scope.requester).await.unwrap();
    let header = reader.messages.get_header(id, Requester::Station).await.unwrap().unwrap();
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
    let letter = reader.seed(message::Type::Personal, "N7LEM", "K1ABC", "Hello").await;
    let note = reader.seed(message::Type::Personal, "N7LEM", "N7LEM", "Note").await;
    reader.messages.mark_sent(letter, &who("N7LEM")).await.unwrap();
    reader.messages.mark_sent(note, &who("N7LEM")).await.unwrap();
    assert_eq!(new_in("K1ABC").await, [] as [u32; 0]);
    assert_eq!(new_in("N7LEM/SENT").await, [] as [u32; 0]);
    assert_eq!(new_in("N7LEM").await, [2]);
}
