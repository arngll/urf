// SPDX-License-Identifier: MIT

use super::*;

fn dot() -> Option<netrom::Alias> {
    Some(netrom::Alias::parse("RAZOR").unwrap())
}

#[test]
fn a_new_link_is_told_every_node_and_user_heard_on_the_others_and_they_of_it() {
    let mut config = test_config_with_link();
    config.links.push(LinkCfg { id: id("VK2RZA"), alias: None });
    let mut server = Server::new(config);
    let (tx0, mut rx0) = link_queue();
    let (tx1, mut rx1) = link_queue();
    server.arrived(&id("K1LOC"), &named("Loc", ""), Room::default());
    server.link_connected(LinkId(0), tx0);
    server.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));
    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
    heard(&mut server, 0, protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));
    heard(&mut server, 0, protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "DX"));
    drain(&mut rx0);

    server.link_connected(LinkId(1), tx1);
    server.link_message_received(LinkId(1), LinkMessage::Handshake("OK".to_string()));

    assert_eq!(
        drain(&mut rx1),
        vec![
            line("*RTL"),
            framed(protocol::frame_node_link(&id("N7LEM"), &id("KB1XYZ"), None, "")),
            framed(protocol::frame_node_link(&id("N7LEM"), &id("VK2DOT"), dot().as_ref(), "")),
            framed(protocol::frame_join(&id("N7LEM"), &id("K1LOC"), "Loc", "")),
            framed(protocol::frame_topic(&id("N7LEM"), &id("K1LOC"), "General")),
            framed(protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT")),
            framed(protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "DX")),
            Outbound::Linked,
        ]
    );
    assert_eq!(
        drain(&mut rx0),
        vec![framed(protocol::frame_node_link(&id("N7LEM"), &id("VK2RZA"), None, ""))]
    );
}

#[test]
fn a_local_users_join_topic_and_leave_are_told_to_each_link() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    server.arrived(&id("K2NEW"), &named("Ned", "ME"), Room::default());
    server.moved(&id("K2NEW"), Room::new("DX"));
    server.departed_here(&id("K2NEW"), &Room::new("DX"));

    let told = vec![
        framed(protocol::frame_join(&id("N7LEM"), &id("K2NEW"), "Ned", "ME")),
        framed(protocol::frame_topic(&id("N7LEM"), &id("K2NEW"), "General")),
        framed(protocol::frame_topic(&id("N7LEM"), &id("K2NEW"), "DX")),
        framed(protocol::frame_leave(&id("N7LEM"), &id("K2NEW"), "Ned", "ME")),
    ];
    assert_eq!(drain(&mut rx0), told);
    assert_eq!(drain(&mut rx1), told);
}

#[test]
fn a_lost_link_unlinks_a_node_on_the_link_it_is_now_heard_on_only() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();
    heard(&mut server, 0, protocol::frame_join(&id("VK2RZA"), &id("K2BBB"), "Bea", "NY"));
    drain(&mut rx0);
    drain(&mut rx1);
    server.take_published();

    server.link_disconnected(LinkId(1));

    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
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
        server.users.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        vec![at("K1LOC", "N7LEM"), at("K2BBB", "VK2RZA"), at("W1AW", "VK2DOT")]
    );
    assert_eq!(server.nodes.keys().cloned().collect::<Vec<_>>(), vec![id("VK2DOT"), id("VK2RZA")]);
}

#[test]
fn a_lost_link_forgets_every_user_heard_on_it_though_its_node_is_known_on_another() {
    let Linked2 { mut server, links: [mut rx0, _] } = linked_to_two();
    heard(&mut server, 1, protocol::frame_join(&id("VK2DOT"), &id("K2BBB"), "Bea", "NY"));
    drain(&mut rx0);
    server.take_published();

    server.link_disconnected(LinkId(1));

    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"), None)),
        ]
    );
    assert_eq!(
        server.take_published(),
        vec![
            (
                id("VK2RZA"),
                Event::Departed {
                    topic: general(),
                    member: remote("G4ABC", "VK2RZA", "Bob", "UK")
                }
            ),
            (
                id("VK2DOT"),
                Event::Departed {
                    topic: general(),
                    member: remote("K2BBB", "VK2DOT", "Bea", "NY")
                }
            ),
        ]
    );
    assert_eq!(
        server.users.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        vec![at("K1LOC", "N7LEM"), at("W1AW", "VK2DOT")]
    );
}

#[test]
fn a_leave_for_a_user_here_is_ignored() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 1, protocol::frame_leave(&id("N7LEM"), &id("K1LOC"), "Loc", ""));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert!(server.users.contains_key(&at("K1LOC", "N7LEM")));
}

#[test]
fn an_unlink_for_a_node_not_heard_on_its_link_is_ignored() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 1, protocol::frame_node_unlink(&id("VK2RZA"), &id("VK2DOT"), None));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert!(server.nodes.contains_key(&id("VK2DOT")));
}

#[test]
fn a_neighbor_heard_of_on_an_earlier_link_is_kept_there_with_the_users_joined_after_it() {
    let Linked2 { mut server, links: [mut rx0, mut rx1] } = linked_to_two();

    heard(&mut server, 0, protocol::frame_node_link(&id("VK2DOT"), &id("VK2RZA"), None, ""));
    heard(&mut server, 0, protocol::frame_join(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK"));
    server.link_disconnected(LinkId(1));

    assert_eq!(
        drain(&mut rx1),
        vec![
            line("Link closed: VK2RZA is now heard of by N7LEM through VK2DOT."),
            Outbound::Close(Ending::Looped)
        ]
    );
    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"), None)),
        ]
    );
    let g4abc = remote("G4ABC", "VK2RZA", "Bob", "UK");
    assert_eq!(
        server.take_published(),
        vec![
            (id("VK2RZA"), Event::Departed { topic: general(), member: g4abc.clone() }),
            (id("VK2RZA"), Event::Arrived { topic: general(), member: g4abc }),
        ]
    );
    assert_eq!(
        server.users.iter().map(|(key, user)| (*key, user.via)).collect::<Vec<_>>(),
        vec![
            (at("G4ABC", "VK2RZA"), Via::Link(LinkId(0))),
            (at("K1LOC", "N7LEM"), Via::Local),
            (at("W1AW", "VK2DOT"), Via::Link(LinkId(0))),
        ]
    );
    assert_eq!(
        server.nodes[&id("VK2RZA")].refs.keys().copied().collect::<Vec<_>>(),
        vec![LinkId(0)]
    );

    heard(&mut server, 0, protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK"));
    heard(&mut server, 0, protocol::frame_node_unlink(&id("VK2DOT"), &id("VK2RZA"), None));

    assert!(!server.nodes.contains_key(&id("VK2RZA")));
    assert!(server.may_dial(LinkId(1)));
}
