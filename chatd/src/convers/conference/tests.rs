// SPDX-License-Identifier: ISC

use bstr::ByteSlice;

use super::*;

const LINK: Id = Id(9);
const FAR: Id = Id(8);

const LEM: ClientId = ClientId(1);
const OTHER: ClientId = ClientId(2);

const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

fn called(name: &str) -> Name {
    Name::parse(name).unwrap()
}

fn conference() -> Conference {
    Conference::new(called("kz2x"), Clock::fixed(NOW))
}

fn named(name: &str) -> Attributes {
    Attributes { name: name.into(), ..Attributes::default() }
}

fn far(name: &str, host: &str) -> Seen {
    Seen {
        callsign: name.into(),
        node: Where::Remote(host.to_owned()),
        attributes: Attributes { name: name.into(), ..Attributes::default() },
    }
}

fn user(user: &str, host: &str, change: Change) -> Host {
    Host::User { user: called(user), host: called(host), timestamp: 0, change }
}

fn user_now(user: &str, host: &str, change: Change) -> Host {
    Host::User { user: called(user), host: called(host), timestamp: 1_700_000_000, change }
}

fn between() -> Conference {
    let mut c = conference();
    c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(FAR, b"/\xff\x80HOST w1aw 1.0\r");
    c
}

fn to_host(said: &[Say], link: Id) -> Vec<Vec<u8>> {
    said.iter()
        .filter_map(|say| match say {
            Say::ToHost(id, host) if *id == link => Some(host.encode()),
            _ => None,
        })
        .collect()
}

fn to_hosts(said: &[Say]) -> Vec<Vec<u8>> {
    said.iter()
        .filter_map(|say| match say {
            Say::Hosts(host) => Some(host.encode()),
            _ => None,
        })
        .collect()
}

fn described(name: &str, personal: &str) -> Attributes {
    Attributes { name: name.into(), personal: personal.into(), ..Attributes::default() }
}

fn on(channel: u32) -> Topic {
    Topic::Convers(Channel(channel))
}

#[test]
fn a_member_who_joins_here_is_told_to_the_hosts_under_their_name() {
    let mut c = conference();
    assert_eq!(
        c.joined(LEM, &named("lem"), Channel(0)),
        vec![Say::Hosts(user_now("lem", "kz2x", Change::Joined(Channel(0))))]
    );
}

#[test]
fn a_caller_with_no_name_is_told_to_the_hosts_only_once_they_give_one() {
    let mut c = conference();
    assert_eq!(c.joined(LEM, &described("", "Hiram, Newington"), Channel(0)), Vec::new());
    assert_eq!(c.moved(LEM, Channel(3)), Vec::new());
    let greeted = c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    assert_eq!(to_host(&greeted, LINK), vec![b"/\xff\x80HOST kz2x 1.0\r".to_vec()]);
    assert_eq!(
        to_hosts(&c.changed(LEM, &described("lem", "Hiram, Newington"))),
        vec![
            b"/\xff\x80USER lem kz2x 1700000000 -1 3\r".to_vec(),
            b"/\xff\x80UDAT lem kz2x Hiram, Newington\r".to_vec(),
        ]
    );
}

#[test]
fn a_member_here_is_told_to_the_hosts_under_the_first_word_of_their_name() {
    let mut c = conference();
    assert_eq!(
        to_hosts(&c.joined(LEM, &described("Hiram Percy", "Newington"), Channel(3))),
        vec![
            b"/\xff\x80USER Hiram kz2x 1700000000 -1 3\r".to_vec(),
            b"/\xff\x80UDAT Hiram kz2x Newington\r".to_vec(),
        ]
    );
}

#[test]
fn a_line_from_someone_unknown_on_a_link_that_has_not_greeted_us_is_ignored() {
    let mut c = conference();
    c.answered(LINK);
    assert_eq!(c.heard(LINK, b"/\xff\x80CMSG VK2DOT 0 hello\r"), Vec::new());
    c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    let said = c.heard(LINK, b"/\xff\x80CMSG VK2DOT 0 hello\r");
    assert_eq!(to_hosts(&said), vec![b"/\xff\x80CMSG VK2DOT 0 hello\r".to_vec()]);
}

#[test]
fn a_caller_who_leaves_before_giving_a_name_is_never_told_to_the_hosts() {
    let mut c = conference();
    c.joined(LEM, &named(""), Channel(0));
    assert_eq!(c.left(LEM, Channel(0)), Vec::new());
    assert_eq!(c.changed(LEM, &named("lem")), Vec::new(), "they are not here any more");
}

#[test]
fn two_sessions_of_one_address_are_two_members() {
    let mut c = conference();
    c.joined(LEM, &named("lem"), Channel(0));
    c.joined(OTHER, &named("hiram"), Channel(3));
    assert_eq!(
        to_hosts(&c.changed(OTHER, &named("percy"))),
        vec![
            b"/\xff\x80USER hiram kz2x 1700000000 3 -1\r".to_vec(),
            b"/\xff\x80USER percy kz2x 1700000000 -1 3\r".to_vec(),
        ]
    );
    assert_eq!(
        to_hosts(&c.left(OTHER, Channel(3))),
        vec![b"/\xff\x80USER percy kz2x 1700000000 3 -1\r".to_vec()]
    );
    assert_eq!(
        to_hosts(&c.said(LEM, Kind::Line, "still here".into(), None)),
        vec![b"/\xff\x80CMSG lem 0 still here\r".to_vec()]
    );
    assert_eq!(
        to_hosts(&c.left(LEM, Channel(0))),
        vec![b"/\xff\x80USER lem kz2x 1700000000 0 -1\r".to_vec()]
    );
}

#[test]
fn what_a_member_here_says_goes_to_the_hosts_on_their_channel() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    assert_eq!(
        c.said(LEM, Kind::Line, "how copy?".into(), None),
        vec![Say::Hosts(Host::Channel {
            user: called("N7LEM"),
            channel: Channel(0),
            text: "how copy?".into()
        })]
    );
    assert_eq!(c.said(LEM, Kind::Notice, "set the topic".into(), None), Vec::new());
}

#[test]
fn a_member_who_moves_is_told_to_the_hosts_as_a_move() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    assert_eq!(
        c.moved(LEM, Channel(3)),
        vec![Say::Hosts(user_now(
            "N7LEM",
            "kz2x",
            Change::Moved { from: Channel(0), to: Channel(3) }
        ))]
    );
    assert_eq!(c.left(LEM, Channel(0)), Vec::new(), "not on that channel any more");
    assert_eq!(
        c.left(LEM, Channel(3)),
        vec![Say::Hosts(user_now("N7LEM", "kz2x", Change::Left(Channel(3))))]
    );
}

#[test]
fn a_member_who_renames_is_told_to_the_hosts_as_leaving_and_joining() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    assert_eq!(
        c.changed(LEM, &named("KD8QQQ")),
        vec![
            Say::Hosts(user_now("N7LEM", "kz2x", Change::Left(Channel(0)))),
            Say::Hosts(user_now("KD8QQQ", "kz2x", Change::Joined(Channel(0)))),
        ]
    );
    assert_eq!(c.changed(LEM, &named("kd8qqq")), Vec::new(), "the same name in another case");
}

#[test]
fn personal_data_a_member_here_sets_or_clears_is_told_to_the_hosts() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    assert_eq!(
        to_hosts(&c.changed(LEM, &described("N7LEM", "Hiram, Newington"))),
        vec![b"/\xff\x80UDAT N7LEM kz2x Hiram, Newington\r".to_vec()]
    );
    assert_eq!(c.changed(LEM, &described("N7LEM", "Hiram, Newington")), Vec::new());
    assert_eq!(
        to_hosts(&c.changed(LEM, &described("N7LEM", ""))),
        vec![b"/\xff\x80UDAT N7LEM kz2x @\r".to_vec()]
    );
}

#[test]
fn a_member_who_joins_here_with_personal_data_is_told_to_the_hosts_with_it() {
    let mut c = conference();
    assert_eq!(
        to_hosts(&c.joined(LEM, &described("N7LEM", "Hiram, Newington"), Channel(3))),
        vec![
            b"/\xff\x80USER N7LEM kz2x 1700000000 -1 3\r".to_vec(),
            b"/\xff\x80UDAT N7LEM kz2x Hiram, Newington\r".to_vec(),
        ]
    );
}

#[test]
fn a_member_who_renames_keeps_their_personal_data_at_the_hosts() {
    let mut c = conference();
    c.joined(LEM, &described("N7LEM", "Hiram, Newington"), Channel(0));
    assert_eq!(
        to_hosts(&c.changed(LEM, &described("hiram", "Hiram, Newington"))),
        vec![
            b"/\xff\x80USER N7LEM kz2x 1700000000 0 -1\r".to_vec(),
            b"/\xff\x80USER hiram kz2x 1700000000 -1 0\r".to_vec(),
            b"/\xff\x80UDAT hiram kz2x Hiram, Newington\r".to_vec(),
        ]
    );
}

#[test]
fn a_host_that_greets_us_is_told_the_personal_data_of_everyone_here_and_elsewhere() {
    let mut c = conference();
    c.joined(LEM, &described("N7LEM", "Hiram, Newington"), Channel(0));
    c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    c.heard(LINK, b"/\xff\x80UDAT VK2DOT vk2dot Dot, Sydney\r");
    let said = c.heard(FAR, b"/\xff\x80HOST w1aw 1.0\r");
    assert_eq!(
        to_host(&said, FAR),
        vec![
            b"/\xff\x80HOST kz2x 1.0\r".to_vec(),
            b"/\xff\x80USER N7LEM kz2x 1700000000 -1 0\r".to_vec(),
            b"/\xff\x80UDAT N7LEM kz2x Hiram, Newington\r".to_vec(),
            b"/\xff\x80USER VK2DOT vk2dot 1700000000 -1 0\r".to_vec(),
            b"/\xff\x80UDAT VK2DOT vk2dot Dot, Sydney\r".to_vec(),
        ]
    );
}

#[test]
fn personal_data_from_another_host_is_published_and_an_at_sign_clears_it() {
    let mut c = between();
    c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    let said = c.heard(LINK, b"/\xff\x80UDAT VK2DOT vk2dot Dot, Sydney\r");
    let mut described = far("VK2DOT", "vk2dot");
    described.attributes.personal = "Dot, Sydney".into();
    assert_eq!(
        said.first(),
        Some(&Say::Bus(called("vk2dot"), Event::Changed { topic: on(0), member: described }))
    );

    let cleared = c.heard(LINK, b"/\xff\x80UDAT VK2DOT vk2dot @\r");
    assert_eq!(
        cleared.first(),
        Some(&Say::Bus(
            called("vk2dot"),
            Event::Changed { topic: on(0), member: far("VK2DOT", "vk2dot") }
        ))
    );
    assert_eq!(to_hosts(&cleared), vec![b"/\xff\x80UDAT VK2DOT vk2dot @\r".to_vec()]);
}

#[test]
fn a_member_elsewhere_who_moves_keeps_their_personal_data() {
    let mut c = between();
    c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    c.heard(LINK, b"/\xff\x80UDAT VK2DOT vk2dot Dot, Sydney\r");
    let said = c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 0 3\r");
    let mut described = far("VK2DOT", "vk2dot");
    described.attributes.personal = "Dot, Sydney".into();
    assert_eq!(
        said.get(1),
        Some(&Say::Bus(called("vk2dot"), Event::Arrived { topic: on(3), member: described }))
    );
}

#[test]
fn a_personal_message_or_invitation_to_a_member_elsewhere_goes_to_the_hosts() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    c.told(LINK, user("VK2DOT", "vk2dot", Change::Joined(Channel(0))));

    assert_eq!(
        c.said(LEM, Kind::Line, "are you there?".into(), Some("vk2dot".into())),
        vec![Say::Hosts(Host::Personal {
            from: called("N7LEM"),
            to: called("VK2DOT"),
            text: "are you there?".into()
        })]
    );
    assert_eq!(
        c.invited(LEM, "VK2DOT".into(), Channel(3)),
        vec![Say::Hosts(Host::Invite {
            from: called("N7LEM"),
            to: called("VK2DOT"),
            channel: Channel(3)
        })]
    );
    assert_eq!(
        c.said(LEM, Kind::Line, "hello".into(), Some("W1AW".into())),
        Vec::new(),
        "nobody is W1AW"
    );
}

#[test]
fn what_another_host_says_is_published_on_its_channel_and_told_to_the_others() {
    let mut c = between();
    c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    c.heard(FAR, b"/\xff\x80USER W1AW w1aw 0 -1 0\r");
    assert_eq!(
        c.heard(LINK, b"/\xff\x80CMSG VK2DOT 0 hello from afar\r"),
        vec![
            Say::Bus(
                called("vk2dot"),
                Event::Said {
                    topic: on(0),
                    from: far("VK2DOT", "vk2dot"),
                    kind: Kind::Line,
                    text: "hello from afar".into(),
                    to: None,
                }
            ),
            Say::Hosts(Host::Channel {
                user: called("VK2DOT"),
                channel: Channel(0),
                text: "hello from afar".into()
            }),
        ]
    );
    assert_eq!(
        c.heard(LINK, b"/\xff\x80UMSG VK2DOT W1AW just you\r"),
        vec![Say::Hosts(Host::Personal {
            from: called("VK2DOT"),
            to: called("W1AW"),
            text: "just you".into()
        })]
    );
}

#[test]
fn a_member_elsewhere_whose_name_is_not_utf_8_is_heard_relayed_and_answered_by_its_octets() {
    let mut c = between();
    c.joined(LEM, &named("lem"), Channel(0));
    let announced = b"/\xff\x80USER M\xD6X vk2dot 0 -1 0\r";
    c.heard(LINK, b"/\xff\x80USER M\xC4X vk2dot 0 -1 0\r");
    assert_eq!(to_hosts(&c.heard(LINK, announced)), vec![announced.to_vec()]);
    let line = b"/\xff\x80CMSG M\xD6X 0 Tr\xE8s bien\r";
    let said = c.heard(LINK, line);
    let Some(Say::Bus(_, Event::Said { from, text, .. })) = said.first() else {
        panic!("a line: {said:?}")
    };
    assert_eq!(
        (from.callsign.as_bstr(), text.as_bstr()),
        (b"M\xD6X".into(), b"Tr\xE8s bien".into())
    );
    assert_eq!(to_hosts(&said), vec![line.to_vec()]);
    let answer = c.said(LEM, Kind::Line, b"\xE0 toi".into(), Some(b"m\xD6x".into()));
    assert_eq!(to_hosts(&answer), vec![b"/\xff\x80UMSG lem m\xD6x \xE0 toi\r".to_vec()]);
}

#[test]
fn a_member_one_host_announces_is_published_and_told_to_the_others() {
    let mut c = between();
    assert_eq!(
        c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r"),
        vec![
            Say::Bus(
                called("vk2dot"),
                Event::Arrived { topic: on(0), member: far("VK2DOT", "vk2dot") }
            ),
            Say::Hosts(user("VK2DOT", "vk2dot", Change::Joined(Channel(0)))),
        ]
    );
    assert_eq!(c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r"), Vec::new());
    assert_eq!(
        c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 0 3\r"),
        vec![
            Say::Bus(
                called("vk2dot"),
                Event::Departed { topic: on(0), member: far("VK2DOT", "vk2dot") }
            ),
            Say::Bus(
                called("vk2dot"),
                Event::Arrived { topic: on(3), member: far("VK2DOT", "vk2dot") }
            ),
            Say::Hosts(user(
                "VK2DOT",
                "vk2dot",
                Change::Moved { from: Channel(0), to: Channel(3) }
            )),
        ]
    );
}

#[test]
fn a_personal_message_or_invitation_from_afar_to_a_member_here_is_published_to_them() {
    let mut c = between();
    c.joined(LEM, &named("lem"), Channel(2));
    c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    assert_eq!(
        c.heard(LINK, b"/\xff\x80UMSG VK2DOT lem just you\r"),
        vec![Say::Bus(
            called("vk2dot"),
            Event::Said {
                topic: on(2),
                from: far("VK2DOT", "vk2dot"),
                kind: Kind::Line,
                text: "just you".into(),
                to: Some("lem".into()),
            }
        )]
    );
    assert_eq!(
        c.heard(LINK, b"/\xff\x80INVI VK2DOT lem 3\r"),
        vec![Say::Bus(
            called("vk2dot"),
            Event::Invited { topic: on(3), from: far("VK2DOT", "vk2dot"), to: "lem".into() }
        )]
    );
}

#[test]
fn a_link_going_down_takes_everyone_heard_through_it_and_the_others_are_told() {
    let mut c = between();
    c.heard(LINK, b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    c.heard(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 3\r");
    c.heard(FAR, b"/\xff\x80USER W1AW w1aw 0 -1 0\r");
    assert_eq!(
        c.unlinked(LINK),
        vec![
            Say::Bus(
                called("k0far"),
                Event::Departed { topic: on(3), member: far("N0CALL", "k0far") }
            ),
            Say::Hosts(user_now("N0CALL", "k0far", Change::Left(Channel(3)))),
            Say::Bus(
                called("vk2dot"),
                Event::Departed { topic: on(0), member: far("VK2DOT", "vk2dot") }
            ),
            Say::Hosts(user_now("VK2DOT", "vk2dot", Change::Left(Channel(0)))),
        ]
    );
}

#[test]
fn a_host_that_greets_us_is_told_who_is_here() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    let said = c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    assert_eq!(
        to_host(&said, LINK),
        vec![
            b"/\xff\x80HOST kz2x 1.0\r".to_vec(),
            b"/\xff\x80USER N7LEM kz2x 1700000000 -1 0\r".to_vec()
        ]
    );
}

#[test]
fn a_host_is_not_told_of_members_heard_through_it() {
    let mut c = conference();
    c.linked(LINK);
    c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 3\r");
    c.linked(FAR);
    let said = c.heard(FAR, b"/\xff\x80HOST w1aw 1.0\r");
    assert_eq!(to_host(&said, FAR), vec![b"/\xff\x80USER N0CALL k0far 1700000000 -1 3\r".to_vec()]);
    c.unlinked(LINK);
    c.linked(LINK);
    let said = c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    assert_eq!(to_host(&said, LINK), Vec::<Vec<u8>>::new(), "N0CALL went with the link");
}

#[test]
fn a_link_going_down_while_its_spare_stands_keeps_that_host_and_speaks_on_the_spare() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    c.linked(Id(2));
    c.heard(Id(2), b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(Id(3), b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(Id(2), b"/\xff\x80USER VK2DOT vk2dot 0 -1 0\r");
    assert_eq!(c.hosts(), vec![Id(2)]);

    assert_eq!(c.unlinked(Id(2)), Vec::new(), "vk2dot is still reachable");
    assert_eq!(c.hosts(), vec![Id(3)], "and the spare speaks now");
    assert_eq!(
        c.said(LEM, Kind::Line, "still there?".into(), Some("VK2DOT".into())),
        vec![Say::Hosts(Host::Personal {
            from: called("N7LEM"),
            to: called("VK2DOT"),
            text: "still there?".into()
        })]
    );
}

#[test]
fn a_host_heard_through_a_second_neighbor_is_a_loop_and_that_link_is_closed() {
    let mut c = between();
    c.heard(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 0\r");
    let said = c.heard(FAR, b"/\xff\x80USER N0CALL k0far 0 -1 0\r");
    assert_eq!(to_host(&said, FAR), vec![b"/\xff\x80LOOP kz2x k0far vk2dot\r".to_vec()]);
    assert_eq!(said.last(), Some(&Say::Close(FAR)), "as JNOS closes the link the loop came in on");
    assert_eq!(said.len(), 2, "and nobody here is told anything");
}

#[test]
fn the_same_member_heard_on_two_links_to_one_neighbor_is_no_loop() {
    let mut c = conference();
    c.linked(LINK);
    c.heard(LINK, b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(Id(3), b"/\xff\x80HOST vk2dot 1.0\r");
    c.heard(LINK, b"/\xff\x80USER N0CALL k0far 0 -1 0\r");
    assert_eq!(c.heard(Id(3), b"/\xff\x80USER N0CALL k0far 0 -1 0\r"), Vec::new());
}

#[test]
fn a_host_that_reports_a_loop_has_its_link_closed() {
    let mut c = between();
    assert_eq!(c.heard(FAR, b"/\xff\x80LOOP w1aw k0far vk2dot\r"), vec![Say::Close(FAR)]);
}

#[test]
fn a_link_going_down_leaves_our_own_members_alone() {
    let mut c = conference();
    c.joined(LEM, &named("N7LEM"), Channel(0));
    assert!(c.unlinked(LINK).is_empty());
    assert_eq!(c.said(LEM, Kind::Line, "still here".into(), None).len(), 1, "our member stays");
}

#[test]
fn a_link_we_open_greets_the_far_end_and_is_a_host_at_once() {
    let mut c = conference();
    assert_eq!(
        c.linked(LINK),
        vec![Say::ToHost(LINK, Host::Hello { name: called("kz2x"), revision: "1.0".into() })]
    );
    assert_eq!(c.hosts(), vec![LINK]);
    let theirs = Host::Hello { name: called("vk2dot"), revision: "1.0".into() };
    assert_eq!(c.heard(LINK, &theirs.encode()), Vec::new());
}

#[test]
fn a_host_that_calls_us_is_told_our_name_once_in_answer() {
    let mut c = conference();
    c.answered(LINK);
    let hello = Host::Hello { name: called("vk2dot"), revision: "1.0".into() };
    assert_eq!(
        c.heard(LINK, &hello.encode()),
        vec![Say::ToHost(LINK, Host::Hello { name: called("kz2x"), revision: "1.0".into() })]
    );
    assert_eq!(c.heard(LINK, &hello.encode()), Vec::new());
}

#[test]
fn the_spare_of_two_links_to_one_host_falls_silent_at_both_ends() {
    let hello = |name: &str| Host::Hello { name: called(name), revision: "1.0".into() };

    let mut here = conference();
    here.linked(Id(1));
    here.heard(Id(1), &hello("vk2dot").encode());
    here.heard(Id(2), &hello("vk2dot").encode());

    let mut there = Conference::new(called("vk2dot"), Clock::fixed(NOW));
    there.linked(Id(2));
    there.heard(Id(2), &hello("kz2x").encode());
    there.heard(Id(1), &hello("kz2x").encode());

    assert_eq!(here.hosts(), vec![Id(1)], "kz2x is the lower name, so the link it opened speaks");
    assert_eq!(there.hosts(), vec![Id(1)], "and the far end says the same of the same circuit");
}

#[test]
fn our_own_name_coming_back_is_a_cycle() {
    let mut c = conference();
    let said = c.told(LINK, Host::Hello { name: called("kz2x"), revision: "1.0".into() });
    assert_eq!(
        said,
        vec![
            Say::ToHost(
                LINK,
                Host::Loop { host: called("kz2x"), looped: called("kz2x"), via: called("kz2x") }
            ),
            Say::Close(LINK),
        ]
    );
}

#[test]
fn a_ping_is_answered_on_the_link_it_came_on() {
    let mut c = between();
    let said = c.heard(LINK, b"/\xff\x80PING\r");
    assert_eq!(to_host(&said, LINK), vec![b"/\xff\x80PONG -1\r".to_vec()]);
    assert_eq!(said.len(), 1, "and no other host is told");
}

#[test]
fn a_line_with_no_mark_on_a_link_is_not_the_conferences() {
    let mut c = between();
    assert_eq!(c.heard(LINK, b"hello there"), Vec::new());
}
