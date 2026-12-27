// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use super::*;

mod cycle;
mod told;

const ROOMY: backlog::Limits =
    backlog::Limits { limit: 10_000, cap: 100_000, period: std::time::Duration::from_secs(3600) };

type Queue = backlog::Reader<Outbound>;

fn link_queue() -> (backlog::Writer<Outbound>, Queue) {
    backlog::backlog(ROOMY)
}

fn at(call: &str, node: &str) -> (station::Id, station::Id) {
    (call.parse::<station::Id>().unwrap(), node.parse::<station::Id>().unwrap())
}

fn id(text: &str) -> station::Id {
    text.parse().unwrap()
}

fn named(name: &str, qth: &str) -> Attributes {
    Attributes { name: name.into(), qth: qth.into(), personal: BString::default() }
}

fn remote(call: &str, node: &str, name: &str, qth: &str) -> Member {
    Member {
        callsign: call.into(),
        node: Where::Remote(node.to_owned()),
        attributes: named(name, qth),
    }
}

fn general() -> Topic {
    Topic::Chat(Room::default())
}

fn test_config() -> Config {
    Config { node_id: "N7LEM".parse::<station::Id>().unwrap(), alias: None, links: vec![] }
}

fn test_config_with_link() -> Config {
    Config {
        node_id: "N7LEM".parse::<station::Id>().unwrap(),
        alias: None,
        links: vec![LinkCfg {
            id: "VK2DOT".parse::<station::Id>().unwrap(),
            alias: Some(netrom::Alias::parse("RAZOR").unwrap()),
        }],
    }
}

struct Linked2 {
    server: Server,
    links: [Queue; 2],
}

fn framed(frame: Frame) -> Outbound {
    Outbound::Message(LinkMessage::Frame(frame))
}

fn line(text: &str) -> Outbound {
    Outbound::Message(LinkMessage::Handshake(text.into()))
}

fn banner() -> Outbound {
    line(&format!("[BPQChatServer-unode-{}]", env!("CARGO_PKG_VERSION")))
}

fn drain(rx: &mut Queue) -> Vec<Outbound> {
    std::iter::from_fn(|| rx.try_recv()).map(|sent| sent.expect("the link keeps up")).collect()
}

fn heard(server: &mut Server, link: u32, frame: Frame) {
    server.link_message_received(LinkId(link), LinkMessage::Frame(frame));
}

fn linked_to_two() -> Linked2 {
    let mut config = test_config_with_link();
    config.links.push(LinkCfg { id: id("VK2RZA"), alias: None });
    let mut server = Server::new(config);
    let (tx0, mut rx0) = link_queue();
    let (tx1, mut rx1) = link_queue();
    for (link, tx) in [(LinkId(0), tx0), (LinkId(1), tx1)] {
        server.link_connected(link, tx);
        server.link_message_received(link, LinkMessage::Handshake("OK".into()));
    }
    heard(&mut server, 0, protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));
    heard(&mut server, 1, protocol::frame_join(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK"));
    server.arrived(&id("K1LOC"), &named("Loc", ""), Room::default());
    drain(&mut rx0);
    drain(&mut rx1);
    server.take_published();
    Linked2 { server, links: [rx0, rx1] }
}

fn said(from: Member, text: &str, to: Option<&str>) -> Event {
    Event::Said {
        topic: general(),
        from,
        kind: Kind::Line,
        text: text.into(),
        to: to.map(BString::from),
    }
}

#[test]
fn a_message_heard_on_two_links_is_published_and_relayed_once() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    let line = protocol::frame_data(&id("VK2DOT"), &id("W1AW"), "Hello");

    heard(&mut server, 0, line.clone());
    heard(&mut server, 1, line.clone());

    assert_eq!(
        server.take_published(),
        vec![(id("VK2DOT"), said(remote("W1AW", "VK2DOT", "Hiram", "CT"), "Hello", None))]
    );
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![framed(line)]);
}

#[test]
fn a_line_a_name_and_a_topic_are_published_and_relayed_as_their_octets() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    let info = protocol::frame_user_info(&id("VK2DOT"), &id("W1AW"), b"Andr\xE9", b"Li\xE8ge");
    let topic = protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), b"Fran\xE7ais");
    let line = protocol::frame_data(&id("VK2DOT"), &id("W1AW"), b"Tr\xE8s bien");
    let french = Room::new(b"Fran\xE7ais");
    heard(&mut server, 1, protocol::frame_topic(&id("VK2RZA"), &id("G4ABC"), b"Fran\xE7ais"));
    drain(&mut rx0);
    server.take_published();

    for frame in [&info, &topic, &line] {
        heard(&mut server, 0, frame.clone());
    }

    let andre = Member {
        callsign: "W1AW".into(),
        node: Where::Remote("VK2DOT".into()),
        attributes: Attributes {
            name: b"Andr\xE9".into(),
            qth: b"Li\xE8ge".into(),
            personal: BString::default(),
        },
    };
    let said = Event::Said {
        topic: Topic::Chat(french),
        from: andre,
        kind: Kind::Line,
        text: b"Tr\xE8s bien".into(),
        to: None,
    };
    assert_eq!(server.take_published().pop(), Some((id("VK2DOT"), said)));
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), [info, topic, line].map(framed).to_vec());
}

#[test]
fn a_message_from_a_user_not_known_is_neither_published_nor_relayed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_data(&id("VK2DOT"), &id("K1XX"), "Hi"));

    assert_eq!(server.take_published(), vec![]);
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_frame_from_a_node_not_known_is_dropped() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_join(&id("KB9ZZZ"), &id("W9X"), "Al", "IL"));

    assert_eq!(server.take_published(), vec![]);
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert!(!server.users.contains_key(&at("W9X", "KB9ZZZ")));
}

#[test]
fn a_join_for_a_user_already_known_is_not_relayed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));

    assert_eq!(server.take_published(), vec![]);
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_leave_for_a_user_not_known_is_not_relayed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_leave(&id("VK2DOT"), &id("K1XX"), "Al", "IL"));

    assert_eq!(server.take_published(), vec![]);
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_topic_frame_is_relayed_only_when_it_changes_a_known_users_topic() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    let moved = protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "DX");

    heard(&mut server, 0, moved.clone());
    heard(&mut server, 0, moved.clone());
    heard(&mut server, 0, protocol::frame_topic(&id("VK2DOT"), &id("K1XX"), "DX"));

    let w1aw = remote("W1AW", "VK2DOT", "Hiram", "CT");
    assert_eq!(
        server.take_published(),
        vec![
            (id("VK2DOT"), Event::Departed { topic: general(), member: w1aw.clone() }),
            (id("VK2DOT"), Event::Arrived { topic: Topic::Chat(Room::new("DX")), member: w1aw }),
        ]
    );
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![framed(moved)]);
}

#[test]
fn a_node_heard_of_is_told_once_to_the_other_links_as_linked_to_this_node() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    let heard_of = protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, "");

    heard(&mut server, 0, heard_of.clone());
    heard(&mut server, 0, heard_of);

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(
        drain(&mut rx1),
        vec![framed(protocol::frame_node_link(&id("N7LEM"), &id("KB1XYZ"), None, ""))]
    );
}

#[test]
fn a_link_is_never_told_of_its_own_node_or_its_users() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 1, protocol::frame_join(&id("VK2DOT"), &id("K2BBB"), "Bea", "NY"));

    assert_eq!(
        server.take_published(),
        vec![(
            id("VK2DOT"),
            Event::Arrived { topic: general(), member: remote("K2BBB", "VK2DOT", "Bea", "NY") }
        )]
    );
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn an_unlink_in_linbpqs_form_forgets_the_node_and_ours_names_its_alias() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    let alias = netrom::Alias::parse("KBNODE").unwrap();
    heard(
        &mut server,
        0,
        protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), Some(&alias), ""),
    );
    drain(&mut rx1);
    heard(&mut server, 0, Frame::parse(b"\x01QVK2DOT KB1XYZ KBNODE").unwrap());
    assert!(!server.nodes.contains_key(&id("KB1XYZ")));
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![framed(Frame::parse(b"\x01QN7LEM KB1XYZ KBNODE").unwrap())]);
}

#[test]
fn a_node_unlink_frame_counts_only_on_the_link_that_knows_the_node() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 1, protocol::frame_node_unlink(&id("VK2RZA"), &id("VK2DOT"), None));
    assert_eq!(drain(&mut rx0), vec![]);
    assert!(server.nodes.contains_key(&id("VK2DOT")));

    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
    drain(&mut rx1);
    heard(&mut server, 0, protocol::frame_node_unlink(&id("VK2DOT"), &id("KB1XYZ"), None));
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(
        drain(&mut rx1),
        vec![framed(protocol::frame_node_unlink(&id("N7LEM"), &id("KB1XYZ"), None))]
    );
    assert!(!server.nodes.contains_key(&id("KB1XYZ")));
}

#[test]
fn a_line_said_here_goes_only_to_links_with_a_user_in_its_topic() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    heard(&mut server, 1, protocol::frame_topic(&id("VK2RZA"), &id("G4ABC"), "DX"));
    drain(&mut rx0);

    server.said(&id("K1LOC"), Kind::Line, "hi".into(), None);
    heard(&mut server, 0, protocol::frame_data(&id("VK2DOT"), &id("W1AW"), "Hello"));

    assert_eq!(
        drain(&mut rx0),
        vec![framed(protocol::frame_data(&id("N7LEM"), &id("K1LOC"), "hi"))]
    );
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_notice_said_here_is_not_relayed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    server.said(&id("K1LOC"), Kind::Notice, "topic changed".into(), None);

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_lost_link_forgets_and_tells_the_others_of_everyone_learned_on_it() {
    let Linked2 { mut server, links: [_, mut rx1] } = linked_to_two();
    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
    heard(&mut server, 0, protocol::frame_join(&id("KB1XYZ"), &id("K1ABC"), "Al", "IL"));
    drain(&mut rx1);
    server.take_published();

    server.link_disconnected(LinkId(0));

    assert_eq!(
        drain(&mut rx1),
        vec![
            framed(protocol::frame_leave(&id("KB1XYZ"), &id("K1ABC"), "Al", "IL")),
            framed(protocol::frame_leave(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT")),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("KB1XYZ"), None)),
            framed(protocol::frame_node_unlink(
                &id("N7LEM"),
                &id("VK2DOT"),
                Some(&netrom::Alias::parse("RAZOR").unwrap())
            )),
        ]
    );
    assert_eq!(
        server.take_published(),
        vec![
            (
                id("KB1XYZ"),
                Event::Departed { topic: general(), member: remote("K1ABC", "KB1XYZ", "Al", "IL") }
            ),
            (
                id("VK2DOT"),
                Event::Departed {
                    topic: general(),
                    member: remote("W1AW", "VK2DOT", "Hiram", "CT")
                }
            ),
        ]
    );
    assert_eq!(
        server.users.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        vec![at("G4ABC", "VK2RZA"), at("K1LOC", "N7LEM")]
    );
    assert_eq!(server.nodes.keys().cloned().collect::<Vec<_>>(), vec![id("VK2RZA")]);
}

#[test]
fn a_node_heard_of_on_a_second_link_is_a_loop_and_that_link_is_closed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
    drain(&mut rx1);

    heard(&mut server, 1, protocol::frame_node_link(&id("VK2RZA"), &id("KB1XYZ"), None, ""));
    heard(&mut server, 1, protocol::frame_join(&id("VK2RZA"), &id("G5NEW"), "Ann", "UK"));

    assert_eq!(
        drain(&mut rx1),
        vec![
            line("Link closed: KB1XYZ is already known to N7LEM through VK2DOT."),
            Outbound::Close(Ending::Looped)
        ]
    );
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(server.take_published(), vec![]);
    assert_eq!(
        server.nodes[&id("KB1XYZ")].refs.keys().copied().collect::<Vec<_>>(),
        vec![LinkId(0)]
    );
    assert!(!server.users.contains_key(&at("G5NEW", "VK2RZA")));
}

#[test]
fn a_node_heard_of_on_an_earlier_link_closes_and_forgets_the_later_link_and_is_kept() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    heard(&mut server, 1, protocol::frame_node_link(&id("VK2RZA"), &id("KB1XYZ"), None, ""));
    drain(&mut rx0);

    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));

    assert_eq!(
        drain(&mut rx1),
        vec![
            line("Link closed: KB1XYZ is now heard of by N7LEM through VK2DOT."),
            Outbound::Close(Ending::Looped)
        ]
    );
    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("KB1XYZ"), None)),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"), None)),
        ]
    );
    assert_eq!(
        server.take_published(),
        vec![(
            id("VK2RZA"),
            Event::Departed { topic: general(), member: remote("G4ABC", "VK2RZA", "Bob", "UK") }
        )]
    );
    assert_eq!(
        server
            .nodes
            .iter()
            .map(|(id, node)| (*id, node.refs.keys().copied().collect()))
            .collect::<Vec<(station::Id, Vec<LinkId>)>>(),
        vec![(id("KB1XYZ"), vec![LinkId(0)]), (id("VK2DOT"), vec![LinkId(0)])]
    );

    server.link_disconnected(LinkId(1));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(server.take_published(), vec![]);
    assert_eq!(
        server.nodes[&id("KB1XYZ")].refs.keys().copied().collect::<Vec<_>>(),
        vec![LinkId(0)]
    );
}

#[test]
fn a_lost_link_does_not_unlink_a_node_still_known_on_another_link() {
    let mut config = test_config_with_link();
    config.links.push(LinkCfg { id: id("VK2RZA"), alias: None });
    config.links.push(LinkCfg { id: id("G0CCC"), alias: None });
    let mut server = Server::new(config);
    let mut rxs: Vec<_> = (0..3)
        .map(|link| {
            let (tx, rx) = link_queue();
            server.link_connected(LinkId(link), tx);
            server.link_message_received(LinkId(link), LinkMessage::Handshake("OK".into()));
            rx
        })
        .collect();
    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
    heard(&mut server, 1, protocol::frame_join(&id("KB1XYZ"), &id("K5ZZZ"), "Zed", "TX"));
    for rx in &mut rxs {
        drain(rx);
    }

    server.link_disconnected(LinkId(0));

    assert_eq!(
        drain(&mut rxs[2]),
        vec![framed(protocol::frame_node_unlink(
            &id("N7LEM"),
            &id("VK2DOT"),
            Some(&netrom::Alias::parse("RAZOR").unwrap())
        ))]
    );
    assert_eq!(
        server.nodes.keys().cloned().collect::<Vec<_>>(),
        vec![id("G0CCC"), id("KB1XYZ"), id("VK2RZA")]
    );
}

#[test]
fn this_node_heard_of_on_a_link_is_a_loop_and_that_link_is_closed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 1, protocol::frame_node_link(&id("VK2RZA"), &id("N7LEM"), None, ""));

    assert_eq!(
        drain(&mut rx1),
        vec![
            line("Link closed: N7LEM is this node, heard of through VK2RZA."),
            Outbound::Close(Ending::Looped)
        ]
    );
    assert_eq!(drain(&mut rx0), vec![]);
}

#[test]
fn a_member_who_arrives_here_is_entered_and_one_who_departs_is_forgotten() {
    let mut server = Server::new(test_config());
    server.arrived(&id("W1AW"), &named("Hiram", ""), Room::default());
    assert!(server.users.contains_key(&at("W1AW", "N7LEM")));
    server.departed_here(&id("W1AW"), &Room::new("DX"));
    assert!(server.users.contains_key(&at("W1AW", "N7LEM")), "not on that topic");
    server.departed_here(&id("W1AW"), &Room::new("general"));
    assert!(!server.users.contains_key(&at("W1AW", "N7LEM")));
}

#[test]
fn a_name_or_qth_a_member_here_sets_is_told_to_the_links() {
    let mut server = Server::new(test_config_with_link());
    let (link_tx, mut link_rx) = link_queue();
    server.link_txs.insert(LinkId(0), link_tx);
    server.links[0].life = Life::Linked;
    server.arrived(&id("W1AW"), &named("Hiram", ""), Room::default());
    drain(&mut link_rx);

    server.changed(&id("W1AW"), &named("Hiram Percy", ""));
    server.changed(&id("W1AW"), &named("Hiram Percy", "Hartford"));
    server.changed(&id("W1AW"), &named("Hiram Percy", "Hartford"));
    assert_eq!(
        drain(&mut link_rx),
        vec![
            framed(protocol::frame_user_info(&id("N7LEM"), &id("W1AW"), "Hiram Percy", "")),
            framed(protocol::frame_user_info(&id("N7LEM"), &id("W1AW"), "Hiram Percy", "Hartford")),
        ]
    );
}

#[test]
fn link_state_machine() {
    let server = Server::new(test_config_with_link());
    assert_eq!(server.links.len(), 1);
    // Links start Connecting; the task connects them.
    assert_eq!(server.links[0].life.name(), "Connecting");
}

#[test]
fn link_connected_sends_rtl() {
    let mut server = Server::new(test_config_with_link());
    let (tx, mut rx) = link_queue();
    server.links[0].life = Life::Connecting;

    server.link_connected(LinkId(0), tx);
    assert_eq!(server.links[0].life.name(), "Greeting");
    assert_eq!(drain(&mut rx), vec![line("*RTL")]);
}

#[test]
fn link_ok_transitions_to_linked() {
    let mut server = Server::new(test_config_with_link());
    server.links[0].life = Life::Greeting;

    server.link_message_received(LinkId(0), LinkMessage::Handshake("OK".into()));
    assert!(server.links[0].life.is_linked());
}

#[test]
fn link_disconnected_cleanup() {
    let mut server = Server::new(test_config_with_link());
    server.links[0].life = Life::Linked;
    let user_key = at("W1AW", "VK2DOT");
    server.users.insert(
        user_key,
        User {
            id: "W1AW".parse::<station::Id>().unwrap(),
            name: "Hiram".into(),
            qth: BString::default(),
            node: "VK2DOT".parse::<station::Id>().unwrap(),
            topic: Room::default(),
            via: Via::Link(LinkId(0)),
        },
    );

    server.link_disconnected(LinkId(0));
    assert!(server.links[0].life.is_idle());
    assert!(!server.users.contains_key(&user_key));
}

#[test]
fn gossip_relay_ignores_own_node() {
    let mut server = Server::new(test_config());
    let (tx, mut rx) = link_queue();
    server.link_txs.insert(LinkId(0), tx);

    let frame = protocol::frame_data(&id("N7LEM"), &id("W1AW"), "Hello");
    server.link_message_received(LinkId(0), LinkMessage::Frame(frame));
    assert_eq!(drain(&mut rx), vec![]);
}

#[test]
fn a_link_that_drops_and_comes_back_is_linked_again() {
    let mut server = Server::new(test_config_with_link());
    let (tx, mut rx) = link_queue();
    server.link_connected(LinkId(0), tx);
    server.link_message_received(LinkId(0), LinkMessage::Handshake("OK".into()));
    assert_eq!(server.links[0].life, Life::Linked);
    assert_eq!(drain(&mut rx), vec![line("*RTL"), Outbound::Linked]);

    server.link_disconnected(LinkId(0));
    assert_eq!(server.links[0].life, Life::Idle);

    let (tx, mut rx) = link_queue();
    server.link_connected(LinkId(0), tx);
    assert_eq!(server.links[0].life, Life::Greeting, "greeting again");
    assert_eq!(drain(&mut rx), vec![line("*RTL")]);
    server.link_message_received(LinkId(0), LinkMessage::Handshake("OK".into()));
    assert_eq!(server.links[0].life, Life::Linked);
}

#[test]
fn a_failed_connect_leaves_the_link_idle() {
    let mut server = Server::new(test_config_with_link());
    server.link_connect_failed(LinkId(0));
    assert_eq!(server.links[0].life, Life::Idle);
}

#[test]
fn a_link_whose_first_connect_failed_greets_when_it_connects() {
    let mut server = Server::new(test_config_with_link());
    let (tx, mut rx) = link_queue();
    server.link_connect_failed(LinkId(0));

    server.link_connected(LinkId(0), tx);

    assert_eq!(drain(&mut rx), vec![line("*RTL")]);
}

#[test]
fn an_answered_link_that_sends_rtl_is_linked_and_told_the_state() {
    let mut server = Server::new(test_config_with_link());
    let (tx, mut rx) = link_queue();
    server.arrived(&id("W1AW"), &named("Hiram", ""), Room::default());

    server.link_answered(LinkId(0), tx);
    assert_eq!(server.links[0].life.name(), "Answering");
    assert_eq!(drain(&mut rx), vec![banner()]);

    server.link_message_received(LinkId(0), LinkMessage::Handshake("*RTL".into()));
    assert_eq!(
        drain(&mut rx),
        vec![
            line("OK"),
            framed(protocol::frame_join(&id("N7LEM"), &id("W1AW"), "Hiram", "")),
            framed(protocol::frame_topic(&id("N7LEM"), &id("W1AW"), "General")),
            Outbound::Linked,
            framed(protocol::frame_keepalive(
                &id("N7LEM"),
                &id("VK2DOT"),
                &format!("unode-{}", env!("CARGO_PKG_VERSION"))
            )),
        ]
    );
    assert_eq!(server.links[0].life, Life::Linked);
}

#[test]
fn an_answered_link_from_a_node_already_known_is_refused() {
    let Linked2 { mut server, links: [_, mut rx1] } = linked_to_two();
    server.link_disconnected(LinkId(0));
    heard(&mut server, 1, protocol::frame_node_link(&id("VK2RZA"), &id("VK2DOT"), None, ""));
    drain(&mut rx1);

    let (tx0, mut rx0) = link_queue();
    server.link_answered(LinkId(0), tx0);
    server.link_message_received(LinkId(0), LinkMessage::Handshake("*RTL".into()));

    assert_eq!(
        drain(&mut rx0),
        vec![
            banner(),
            line("Link refused: VK2DOT is already known to N7LEM."),
            Outbound::Close(Ending::Refused)
        ]
    );
    assert_eq!(drain(&mut rx1), vec![]);
    assert_eq!(server.links[0].life, Life::Idle);
}

#[test]
fn an_answered_link_that_says_anything_but_rtl_is_closed() {
    let mut server = Server::new(test_config_with_link());
    let (tx, mut rx) = link_queue();
    server.link_answered(LinkId(0), tx);

    let sid = LinkMessage::Handshake("[BPQChatServer-6.0.25.1]".into());
    server.link_message_received(LinkId(0), sid);
    assert_eq!(drain(&mut rx), vec![banner()]);

    server.link_message_received(LinkId(0), LinkMessage::Handshake("hello".into()));
    assert_eq!(
        drain(&mut rx),
        vec![
            line("Unexpected line on a chat link; disconnecting."),
            Outbound::Close(Ending::Refused)
        ]
    );
    assert_eq!(server.links[0].life, Life::Idle);
}

#[test]
fn a_private_line_goes_only_to_the_link_its_target_was_learned_on() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    server.said(&id("K1LOC"), Kind::Line, "hi".into(), Some("g4abc".into()));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(
        drain(&mut rx1),
        vec![framed(protocol::frame_send(&id("N7LEM"), &id("K1LOC"), &id("G4ABC"), "hi"))]
    );
}

#[test]
fn a_private_line_from_a_link_to_a_member_here_is_published_to_them() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_send(&id("VK2DOT"), &id("W1AW"), &id("K1LOC"), "psst"));

    assert_eq!(
        server.take_published(),
        vec![(id("VK2DOT"), said(remote("W1AW", "VK2DOT", "Hiram", "CT"), "psst", Some("K1LOC")))]
    );
    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_private_message_from_or_to_a_user_not_known_is_not_relayed() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_send(&id("VK2DOT"), &id("K1XX"), &id("G4ABC"), "a"));
    heard(&mut server, 0, protocol::frame_send(&id("VK2DOT"), &id("W1AW"), &id("K9ZZZ"), "b"));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
}

#[test]
fn a_keepalive_records_the_version_against_the_node_that_sent_it() {
    let Linked2 { mut server, .. } = linked_to_two();

    heard(&mut server, 0, protocol::frame_keepalive(&id("VK2DOT"), &id("N7LEM"), "6.0.25.1"));

    assert_eq!(server.nodes[&id("VK2DOT")].version, Some("6.0.25.1".into()));
}

#[test]
fn a_member_here_who_says_the_same_line_twice_is_heard_twice() {
    let Linked2 { mut server, links: [mut rx0, _] } = linked_to_two();
    let said = framed(protocol::frame_data(&id("N7LEM"), &id("K1LOC"), "hi"));

    server.said(&id("K1LOC"), Kind::Line, "hi".into(), None);
    server.said(&id("K1LOC"), Kind::Line, "hi".into(), None);

    assert_eq!(drain(&mut rx0), vec![said.clone(), said]);
}

#[test]
fn a_callsign_in_chat_at_another_node_is_not_entered_here() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    server.arrived(&id("W1AW"), &named("Hiram", ""), Room::default());

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert_eq!(server.users.get(&at("W1AW", "VK2DOT")).unwrap().via, Via::Link(LinkId(0)));
    assert!(!server.users.contains_key(&at("W1AW", "N7LEM")));
}

#[test]
fn a_topic_named_in_another_case_is_the_same_topic() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    server.moved(&id("K1LOC"), Room::new("general"));
    heard(&mut server, 0, protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "GENERAL"));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert_eq!(server.take_published(), vec![]);
}

#[test]
fn a_link_whose_node_is_known_is_not_dialed() {
    let Linked2 { mut server, links: [mut rx0, _] } = linked_to_two();
    server.link_disconnected(LinkId(0));
    assert!(server.may_dial(LinkId(0)));
    heard(&mut server, 1, protocol::frame_node_link(&id("VK2RZA"), &id("VK2DOT"), None, ""));
    drain(&mut rx0);

    assert!(!server.may_dial(LinkId(0)));
    assert_eq!(server.links[0].life, Life::Idle);
    assert_eq!(drain(&mut rx0), vec![]);
}

#[test]
fn ok_from_a_node_that_became_known_meanwhile_drops_the_link() {
    let Linked2 { mut server, links: [_, mut rx1] } = linked_to_two();
    server.link_disconnected(LinkId(0));
    let (tx0, mut rx0) = link_queue();
    server.link_connected(LinkId(0), tx0);
    heard(&mut server, 1, protocol::frame_node_link(&id("VK2RZA"), &id("VK2DOT"), None, ""));
    drain(&mut rx0);
    drain(&mut rx1);

    server.link_message_received(LinkId(0), LinkMessage::Handshake("OK".into()));

    assert_eq!(drain(&mut rx0), vec![Outbound::Close(Ending::Looped)]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert_eq!(server.links[0].life, Life::Idle);
}

#[test]
fn rtl_on_a_link_stationd_dialed_is_not_answered() {
    let mut server = Server::new(test_config_with_link());
    let (tx, mut rx) = link_queue();
    server.link_connected(LinkId(0), tx);
    drain(&mut rx);

    server.link_message_received(LinkId(0), LinkMessage::Handshake("*RTL".into()));

    assert_eq!(drain(&mut rx), vec![]);
    assert_eq!(server.links[0].life, Life::Greeting);
}

#[test]
fn an_answered_circuit_replaces_the_link_it_had() {
    let Linked2 { mut server, links: [_, mut rx1] } = linked_to_two();

    let (tx0, mut rx0) = link_queue();
    server.link_answered(LinkId(0), tx0);

    assert_eq!(server.links[0].life.name(), "Answering");
    assert_eq!(drain(&mut rx0), vec![banner()]);
    assert_eq!(
        drain(&mut rx1),
        vec![
            framed(protocol::frame_leave(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT")),
            framed(protocol::frame_node_unlink(
                &id("N7LEM"),
                &id("VK2DOT"),
                Some(&netrom::Alias::parse("RAZOR").unwrap())
            )),
        ]
    );
    assert!(!server.users.contains_key(&at("W1AW", "VK2DOT")));
}

#[test]
fn timer_tick_does_not_connect() {
    let mut server = Server::new(test_config_with_link());
    server.links[0].life = Life::Idle;
    server.timer_tick();
    assert!(server.links[0].life.is_idle());
}

#[test]
fn every_configured_link_is_one_the_task_runs() {
    let server = Server::new(test_config_with_link());
    let links: Vec<_> = server.links().collect();
    assert_eq!(links, vec![(LinkId(0), &"VK2DOT".parse::<station::Id>().unwrap())]);
}

#[test]
fn duplicate_suppression() {
    let mut server = Server::new(test_config());
    assert!(!server.is_duplicate(&id("W1AW"), "Hello".into()));
    assert!(server.is_duplicate(&id("W1AW"), "Hello".into()));
    assert!(!server.is_duplicate(&id("W1AW"), "World".into()));
    assert!(!server.is_duplicate(&id("N7LEM"), "Hello".into()));
}

#[test]
fn lines_that_differ_in_an_octet_of_their_first_99_characters_are_not_duplicates() {
    let mut server = Server::new(test_config());
    let line = |start: &[u8], filler: usize, end: &[u8]| -> BString {
        [start, &vec![b'x'; filler], end].concat().into()
    };
    assert!(!server.is_duplicate(&id("W1AW"), line(b"\xE8", 98, b"a").as_ref()));
    assert!(!server.is_duplicate(&id("W1AW"), line(b"\xE9", 98, b"a").as_ref()));
    assert!(server.is_duplicate(&id("W1AW"), line(b"\xE8", 98, b"b").as_ref()));
    assert!(!server.is_duplicate(&id("W1AW"), line(b"\xE8", 97, b"b").as_ref()));
}

#[tokio::test(start_paused = true)]
async fn a_repeated_message_is_a_duplicate_only_within_its_ttl() {
    let mut server = Server::new(test_config());
    assert!(!server.is_duplicate(&id("W1AW"), "Hello".into()));
    tokio::time::advance(std::time::Duration::from_secs(DUP_TTL_SECS)).await;
    assert!(server.is_duplicate(&id("W1AW"), "Hello".into()), "still within the ttl");
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    assert!(!server.is_duplicate(&id("W1AW"), "Hello".into()), "the ttl has passed");
}

#[test]
fn the_known_nodes_begin_with_this_one_and_the_circuits_are_the_configured_links() {
    let mut config = test_config_with_link();
    config.alias = Some(netrom::Alias::parse("LEM").unwrap());
    let server = Server::new(config);
    assert_eq!(
        server.known_nodes(),
        [KnownNode {
            id: id("N7LEM"),
            alias: Some(netrom::Alias::parse("LEM").unwrap()),
            version: Some(VERSION.into()),
            local: true,
        }]
    );
    assert_eq!(
        server.circuits(),
        [ChatLink {
            id: id("VK2DOT"),
            alias: Some(netrom::Alias::parse("RAZOR").unwrap()),
            life: Life::Connecting,
        }]
    );
}
