// SPDX-License-Identifier: ISC

use messagesd_client::message::{Category, Scope, Sequence, SequenceMark};
use urf::types::message::testing::{self, NOW as STATION_NOW};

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
            dst: urf::types::message::testing::station(to, at),
            ..new_message(kind, from, to, subject, STATION_NOW)
        };
        self.messages.create_message(new, "body").unwrap()
    }

    fn select(&self, which: &Selection) -> Vec<message::Entry> {
        let scope = Scope { killed: which.killed(), ..self.scope.clone() };
        self.messages.select(which, &scope).unwrap()
    }

    fn subjects(&self, which: &Selection) -> Vec<String> {
        self.select(which).into_iter().map(|entry| entry.header.subject).collect()
    }
}

#[test]
fn a_listing_of_no_messages_is_empty() {
    let reader = Reader::user("N7LEM");
    assert_eq!(reader.select(&Selection::All), []);
}

#[test]
fn a_listing_of_all_has_the_personal_messages_and_the_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Weather");
    assert_eq!(reader.subjects(&Selection::All), ["Hello", "Weather"]);
}

#[test]
fn a_listing_of_the_last_three_has_the_newest_three_in_order() {
    let reader = Reader::user("N7LEM");
    for i in 0..5 {
        reader.seed(message::Type::Bulletin, "W1AW", "WX", &format!("msg {i}"));
    }
    let last = Selection::Last(3, Box::new(Selection::All));
    assert_eq!(reader.subjects(&last), ["msg 2", "msg 3", "msg 4"]);
}

#[test]
fn a_listing_of_ones_own_has_what_is_addressed_to_the_user() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "For me");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Not mine");
    assert_eq!(reader.subjects(&Selection::Mine), ["For me"]);
}

#[test]
fn mail_reaches_the_operator_whatever_ssid_they_arrive_on() {
    let reader = Reader::user("N7LEM-7");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "For me");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Not mine");
    assert_eq!(
        reader.subjects(&Selection::Mine),
        ["For me"],
        "an SSID says which station an operator called from, not who they are"
    );
}

#[test]
fn someone_elses_personal_message_is_neither_shown_nor_listed() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");
    reader.seed(message::Type::Personal, "N7LEM", "K1ABC", "Mine out");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Mine in");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "WW"), "Weather");

    let read = reader.messages.read(&name("K1ABC/1"), reader.scope.requester).unwrap();
    assert_eq!(read, store::Read::NotYours);
    assert_eq!(reader.subjects(&Selection::All), ["Mine out", "Mine in", "Weather"]);
    assert_eq!(reader.subjects(&Selection::To("K1ABC".into())), ["Mine out"]);
    assert_eq!(reader.subjects(&Selection::From("W1AW".into())), ["Mine in", "Weather"]);
    assert_eq!(reader.subjects(&Selection::At(message::At::new("WW").unwrap())), ["Weather"]);
}

#[test]
fn the_sysop_reads_and_lists_everything() {
    let reader = Reader::sysop("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");

    let read = reader.messages.read(&name("K1ABC/1"), reader.scope.requester).unwrap();
    let store::Read::Message(content) = read else { panic!("{read:?}") };
    assert_eq!(content.body, "body");
    assert_eq!(reader.subjects(&Selection::All), ["Theirs"]);
    assert_eq!(reader.subjects(&Selection::To("K1ABC".into())), ["Theirs"]);
}

#[test]
fn a_killed_message_is_listed_by_status_k_and_by_nothing_else() {
    let reader = Reader::sysop("N7LEM");
    let kept = reader.seed(message::Type::Personal, "VK2DOT", "W1AW", "Kept");
    let killed = reader.seed(message::Type::Personal, "VK2DOT", "W1AW", "Killed");
    let answer = reader.messages.kill_message(killed, reader.scope.requester).unwrap();
    assert_eq!(answer, store::KillResult::Killed);

    assert_eq!((kept, killed), (message::Id(1), message::Id(2)));
    let status_k = Selection::Status(message::Status::Killed);
    assert_eq!(ids(&reader.select(&status_k)), [2]);
    assert_eq!(ids(&reader.select(&Selection::All)), [1]);
}

#[test]
fn nothing_is_found_in_the_sent_area_of_another_but_by_the_sysop() {
    let reader = Reader::user("KZ2X");
    reader.seed(message::Type::Bulletin, "N7LEM", "WX", "Rain");
    let messages = &reader.messages;
    let sent = name("N7LEM/SENT/1");
    let user = reader.scope.requester;
    assert_eq!(messages.read(&sent, user).unwrap(), store::Read::NotFound);
    assert_eq!(messages.numbered(&sent.clone().into(), user).unwrap(), []);
    let read = messages.read(&name("WX/1"), user).unwrap();
    assert!(matches!(read, store::Read::Message(_)), "{read:?}");

    let sysop = Requester::Sysop(who("KZ2X"));
    let read = messages.read(&sent, sysop).unwrap();
    assert!(matches!(read, store::Read::Message(_)), "{read:?}");
    assert_eq!(messages.numbered(&sent.clone().into(), sysop).unwrap(), [sent]);
}

#[test]
fn a_listing_of_a_category_has_its_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    reader.seed(message::Type::Bulletin, "W1AW", "DX", "DX spot");
    assert_eq!(reader.subjects(&Selection::Bulletins(Some("WX".into()))), ["Rain"]);
}

#[test]
fn a_listing_by_sender_has_what_that_sender_sent() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "From W1AW");
    reader.seed(message::Type::Personal, "K1ABC", "N7LEM", "From K1ABC");
    let entries = reader.select(&Selection::From("W1AW".into()));
    let senders: Vec<String> = entries.iter().map(|entry| entry.header.from.to_string()).collect();
    assert_eq!(senders, ["W1AW"]);
}

#[test]
fn a_listing_by_addressee_has_what_that_addressee_was_sent() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "To me");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "To them");
    assert_eq!(reader.subjects(&Selection::To("N7LEM".into())), ["To me"]);
}

#[test]
fn a_listing_by_the_at_field_has_what_is_addressed_there() {
    let reader = Reader::user("N7LEM");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "NOAM"), "At NOAM");
    reader.seed_at(message::Type::Bulletin, "W1AW", ("WX", "EUR"), "At EUR");
    assert_eq!(reader.subjects(&Selection::At(message::At::new("NOAM").unwrap())), ["At NOAM"]);
}

#[test]
fn a_reversed_listing_shows_the_newest_first() {
    let reader = Reader::user("K1ABC");
    for subject in ["first", "second", "third"] {
        reader.seed(message::Type::Personal, "K1ABC", "K1ABC", subject);
    }
    assert_eq!(reader.subjects(&Selection::All), ["first", "second", "third"]);
    let reversed = Selection::Reversed(Box::new(Selection::All));
    assert_eq!(reader.subjects(&reversed), ["third", "second", "first"]);
}

#[test]
fn a_users_unread_personal_messages_are_counted() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Unread");
    assert_eq!(reader.messages.count_new_for(&who("N7LEM")).unwrap(), 1);
}

#[test]
fn the_message_count_has_the_personal_messages_and_the_bulletins() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Weather");
    assert_eq!(reader.messages.message_count().unwrap(), 2);
}

#[test]
fn each_bulletin_category_is_named_with_how_much_is_in_it() {
    let reader = Reader::user("K1ABC");
    for (to, subject) in
        [("ALL", "a notice"), ("ALL", "another notice"), ("SALE", "a radio"), ("NOAM", "a net")]
    {
        reader.seed(message::Type::Bulletin, "W1AW", to, subject);
    }
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "hello");
    reader.messages.mark_shown(&name("ALL/1"), NOW, reader.scope.requester).unwrap();

    assert_eq!(
        reader.messages.categories(Some(&who("K1ABC"))).unwrap(),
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

#[test]
fn a_user_marks_the_messages_they_may_read_and_lists_the_sequences() {
    let reader = Reader::user("N7LEM");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    reader.seed(message::Type::Bulletin, "W1AW", "WX", "Snow");
    reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");
    let mark = |name: &Name, which: &Selection, mark: SequenceMark| {
        reader.messages.mark_sequence(name, which, mark, &reader.scope).unwrap()
    };
    let new = || ids(&reader.select(&Selection::New));
    let sequences = || reader.messages.sequences(&who("N7LEM")).unwrap();
    let todo: Name = "todo".parse().unwrap();

    assert_eq!(sequences(), []);
    assert_eq!(mark(&Name::seen(), &Selection::All, SequenceMark::Add), 2);
    assert_eq!(new(), [] as [u32; 0]);
    assert_eq!(mark(&Name::seen(), &selected("WX/1"), SequenceMark::Delete), 1);
    assert_eq!(new(), [1]);
    assert_eq!(mark(&todo, &Selection::All, SequenceMark::Add), 2);
    assert_eq!(new(), [1], "only seen says what is new");
    assert_eq!(
        sequences(),
        [
            Sequence { area: testing::area("WX"), name: Name::seen(), members: 1 },
            Sequence { area: testing::area("WX"), name: todo, members: 2 },
        ]
    );
}

#[test]
fn a_message_shown_to_its_addressee_is_read_and_seen() {
    let reader = Reader::user("N7LEM");
    let id = reader.seed(message::Type::Personal, "W1AW", "N7LEM", "Hello");
    reader.messages.mark_shown(&name("N7LEM/1"), NOW, reader.scope.requester).unwrap();
    let header = reader.messages.get_header(id, Requester::Station).unwrap().unwrap();
    assert_eq!(header.read_at, Some(NOW));
    assert_eq!(ids(&reader.select(&Selection::New)), [] as [u32; 0]);
}

#[test]
fn a_bulletin_shown_is_seen_and_not_marked_read() {
    let reader = Reader::user("N7LEM");
    let id = reader.seed(message::Type::Bulletin, "W1AW", "WX", "Rain");
    reader.messages.mark_shown(&name("WX/1"), NOW, reader.scope.requester).unwrap();
    let header = reader.messages.get_header(id, Requester::Station).unwrap().unwrap();
    assert_eq!(header.read_at, None);
    assert_eq!(ids(&reader.select(&Selection::New)), [] as [u32; 0]);
}

#[test]
fn a_personal_message_shown_to_a_sysop_it_is_not_for_is_seen_and_stays_unread() {
    let reader = Reader::sysop("N7LEM");
    let id = reader.seed(message::Type::Personal, "W1AW", "K1ABC", "Theirs");
    reader.messages.mark_shown(&name("K1ABC/1"), NOW, reader.scope.requester).unwrap();
    let header = reader.messages.get_header(id, Requester::Station).unwrap().unwrap();
    assert_eq!(header.read_at, None);
    assert_eq!(ids(&reader.select(&Selection::New)), [] as [u32; 0]);
}

#[test]
fn a_message_sent_is_seen_by_its_sender_in_every_area_but_their_own() {
    let reader = Reader::user("N7LEM");
    let new_in = |area: &str| {
        let area = Box::new(Selection::Area(testing::area(area)));
        ids(&reader.select(&Selection::And(area, Box::new(Selection::New))))
    };
    let letter = reader.seed(message::Type::Personal, "N7LEM", "K1ABC", "Hello");
    let note = reader.seed(message::Type::Personal, "N7LEM", "N7LEM", "Note");
    reader.messages.mark_sent(letter, &who("N7LEM")).unwrap();
    reader.messages.mark_sent(note, &who("N7LEM")).unwrap();
    assert_eq!(new_in("K1ABC"), [] as [u32; 0]);
    assert_eq!(new_in("N7LEM/SENT"), [] as [u32; 0]);
    assert_eq!(new_in("N7LEM"), [2]);
}
