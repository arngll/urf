// SPDX-License-Identifier: MIT

use super::*;

fn dot() -> Option<netrom::Alias> {
    Some(netrom::Alias::parse("RAZOR").unwrap())
}

#[test]
fn a_new_link_is_told_every_node_and_user_heard_on_the_others_and_they_of_it() {
    let mut config = test_config_with_link();
    config.links.push(LinkCfg { id: id("VK2RZA"), alias: None });
    let mut engine = Engine::new(config);
    let (tx0, mut rx0) = mpsc::channel(64);
    let (tx1, mut rx1) = mpsc::channel(64);
    let (tx, _local) = mpsc::channel(64);
    engine.user_login(&id("K1LOC"), "Loc", "", tx).unwrap();
    engine.link_connected(LinkId(0), tx0);
    engine.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));
    heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("KB1XYZ"), None, ""));
    heard(&mut engine, 0, protocol::frame_join(&id("VK2DOT"), &id("W1AW"), "Hiram", "CT"));
    heard(&mut engine, 0, protocol::frame_topic(&id("VK2DOT"), &id("W1AW"), "DX"));
    drain(&mut rx0);

    engine.link_connected(LinkId(1), tx1);
    engine.link_message_received(LinkId(1), LinkMessage::Handshake("OK".to_string()));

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
    let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();
    let (tx, _local) = mpsc::channel(64);

    let (user, _) = engine.user_login(&id("K2NEW"), "Ned", "ME", tx).unwrap();
    engine.user_input(user, "/T DX");
    engine.user_logout(user);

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
    let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, .. } = linked_to_two();
    heard(&mut engine, 0, protocol::frame_join(&id("VK2RZA"), &id("K2BBB"), "Bea", "NY"));
    drain(&mut rx0);
    drain(&mut rx1);
    drain(&mut local);

    engine.link_disconnected(LinkId(1));

    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"), None)),
        ]
    );
    assert_eq!(drain(&mut local), vec!["*** G4ABC has left (link lost)\n".to_string()]);
    assert_eq!(
        engine.users.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        vec![at("K1LOC", "N7LEM"), at("K2BBB", "VK2RZA"), at("W1AW", "VK2DOT")]
    );
    assert_eq!(engine.nodes.keys().cloned().collect::<Vec<_>>(), vec![id("VK2DOT"), id("VK2RZA")]);
}

#[test]
fn a_lost_link_forgets_every_user_heard_on_it_though_its_node_is_known_on_another() {
    let Linked2 { mut engine, links: [mut rx0, _], mut local, .. } = linked_to_two();
    heard(&mut engine, 1, protocol::frame_join(&id("VK2DOT"), &id("K2BBB"), "Bea", "NY"));
    drain(&mut rx0);
    drain(&mut local);

    engine.link_disconnected(LinkId(1));

    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK")),
            framed(protocol::frame_node_unlink(&id("N7LEM"), &id("VK2RZA"), None)),
        ]
    );
    assert_eq!(
        drain(&mut local),
        vec![
            "*** G4ABC has left (link lost)\n".to_string(),
            "*** K2BBB has left (link lost)\n".to_string()
        ]
    );
    assert_eq!(
        engine.users.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        vec![at("K1LOC", "N7LEM"), at("W1AW", "VK2DOT")]
    );
}

#[test]
fn a_leave_for_a_user_here_is_ignored() {
    let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

    heard(&mut engine, 1, protocol::frame_leave(&id("N7LEM"), &id("K1LOC"), "Loc", ""));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert!(engine.users.contains_key(&at("K1LOC", "N7LEM")));
}

#[test]
fn an_unlink_for_a_node_not_heard_on_its_link_is_ignored() {
    let Linked2 { mut engine, links: [mut rx0, mut rx1], .. } = linked_to_two();

    heard(&mut engine, 1, protocol::frame_node_unlink(&id("VK2RZA"), &id("VK2DOT"), None));

    assert_eq!(drain(&mut rx0), vec![]);
    assert_eq!(drain(&mut rx1), vec![]);
    assert!(engine.nodes.contains_key(&id("VK2DOT")));
}

#[test]
fn a_neighbor_heard_of_on_an_earlier_link_is_kept_there_with_the_users_joined_after_it() {
    let Linked2 { mut engine, links: [mut rx0, mut rx1], mut local, user, .. } = linked_to_two();

    heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("VK2RZA"), None, ""));
    heard(&mut engine, 0, protocol::frame_join(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK"));
    engine.link_disconnected(LinkId(1));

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
    assert_eq!(
        drain(&mut local),
        vec![
            "*** G4ABC has left (link lost)\n".to_string(),
            "*** G4ABC (VK2RZA) has joined the chat\n".to_string()
        ]
    );
    assert_eq!(
        engine.users.iter().map(|(key, user)| (*key, user.via)).collect::<Vec<_>>(),
        vec![
            (at("G4ABC", "VK2RZA"), Via::Link(LinkId(0))),
            (at("K1LOC", "N7LEM"), Via::Local(user)),
            (at("W1AW", "VK2DOT"), Via::Link(LinkId(0))),
        ]
    );
    assert_eq!(
        engine.nodes[&id("VK2RZA")].refs.keys().copied().collect::<Vec<_>>(),
        vec![LinkId(0)]
    );

    heard(&mut engine, 0, protocol::frame_leave(&id("VK2RZA"), &id("G4ABC"), "Bob", "UK"));
    heard(&mut engine, 0, protocol::frame_node_unlink(&id("VK2DOT"), &id("VK2RZA"), None));

    assert!(!engine.nodes.contains_key(&id("VK2RZA")));
    assert!(engine.may_dial(LinkId(1)));
}

fn linked_through(capacity: usize) -> (Engine, mpsc::Sender<Outbound>, mpsc::Receiver<Outbound>) {
    let mut engine = Engine::new(test_config_with_link());
    let (tx, mut rx) = mpsc::channel(capacity);
    engine.link_connected(LinkId(0), tx.clone());
    engine.link_message_received(LinkId(0), LinkMessage::Handshake("OK".to_string()));
    drain(&mut rx);
    (engine, tx, rx)
}

#[test]
fn a_join_that_does_not_fit_in_the_link_s_channel_is_not_recorded_as_told() {
    let (mut engine, filler, mut rx) = linked_through(4);
    for _ in 0..3 {
        filler.try_send(Outbound::Linked).unwrap();
    }
    let (tx, _local) = mpsc::channel(64);

    engine.user_login(&id("K2NEW"), "Ned", "ME", tx).unwrap();

    assert_eq!(engine.links[0].told, Told::default());
    assert_eq!(drain(&mut rx), vec![Outbound::Linked, Outbound::Linked, Outbound::Linked]);
}

#[test]
fn a_join_that_did_not_fit_is_sent_on_the_next_tick_once_there_is_room() {
    let (mut engine, filler, mut rx) = linked_through(4);
    for _ in 0..3 {
        filler.try_send(Outbound::Linked).unwrap();
    }
    let (tx, _local) = mpsc::channel(64);
    engine.user_login(&id("K2NEW"), "Ned", "ME", tx).unwrap();
    drain(&mut rx);

    engine.timer_tick();

    assert_eq!(
        drain(&mut rx),
        vec![
            framed(protocol::frame_join(&id("N7LEM"), &id("K2NEW"), "Ned", "ME")),
            framed(protocol::frame_topic(&id("N7LEM"), &id("K2NEW"), "General")),
            framed(protocol::frame_keepalive(
                &id("N7LEM"),
                &id("VK2DOT"),
                &format!("unode-{}", env!("CARGO_PKG_VERSION"))
            )),
        ]
    );
    assert_eq!(
        engine.links[0].told.users.keys().copied().collect::<Vec<_>>(),
        vec![at("K2NEW", "N7LEM")]
    );
}

#[tokio::test(start_paused = true)]
async fn a_web_poster_is_told_to_have_left_no_sooner_than_three_seconds_after_it_joined() {
    let Linked2 { mut engine, links: [mut rx0, _], .. } = linked_to_two();
    let keepalive = framed(protocol::frame_keepalive(
        &id("N7LEM"),
        &id("VK2DOT"),
        &format!("unode-{}", env!("CARGO_PKG_VERSION")),
    ));

    engine.post(&id("K9WEB"), "", "hello").unwrap();
    assert_eq!(
        drain(&mut rx0),
        vec![
            framed(protocol::frame_join(&id("N7LEM"), &id("K9WEB"), "K9WEB", "")),
            framed(protocol::frame_topic(&id("N7LEM"), &id("K9WEB"), "General")),
            framed(protocol::frame_data(&id("N7LEM"), &id("K9WEB"), "hello")),
        ]
    );

    tokio::time::advance(std::time::Duration::from_millis(2_999)).await;
    engine.timer_tick();
    assert_eq!(drain(&mut rx0), vec![keepalive.clone()]);

    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    engine.timer_tick();
    assert_eq!(
        drain(&mut rx0),
        vec![framed(protocol::frame_leave(&id("N7LEM"), &id("K9WEB"), "K9WEB", "")), keepalive]
    );
}

#[test]
fn a_close_still_fits_when_told_changes_have_filled_the_channel_to_its_reserve() {
    let (mut engine, filler, mut rx) = linked_through(5);
    for _ in 0..2 {
        filler.try_send(Outbound::Linked).unwrap();
    }
    let (tx, _local) = mpsc::channel(64);
    engine.user_login(&id("K2NEW"), "Ned", "ME", tx).unwrap();

    heard(&mut engine, 0, protocol::frame_node_link(&id("VK2DOT"), &id("N7LEM"), None, ""));

    assert_eq!(
        drain(&mut rx),
        vec![
            Outbound::Linked,
            Outbound::Linked,
            line("Link closed: N7LEM is this node, heard of through VK2DOT."),
            Outbound::Close(Ending::Looped),
        ]
    );
}
