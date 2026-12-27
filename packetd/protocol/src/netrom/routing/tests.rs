// SPDX-License-Identifier: ISC

//! The routing table's worked examples and theorems: NODES and RIFs heard, routes chosen, aged and told.

use super::aliases::ALIASES_PER_DESTINATION;
use super::telling::{LEAST_CHANGE_TOLD, alias_option};
use super::*;
use crate::netrom::inp3::Rip;
use urf::netrom::codec::header::{NetworkHeader, NodeAddress, TransportHeader};
use urf::netrom::testing::alias;
use urf::station::testing::id;
use urf_protocol::netrom::Opcode;

fn q(n: u8) -> Quality {
    Quality::new(n).unwrap()
}

fn count(n: u8) -> Obsolescence {
    Obsolescence::count(n).unwrap()
}

fn via(s: &str, port: u8) -> Via<u8> {
    Via { id: id(s), port }
}

fn params() -> Params {
    Params {
        node: id("NJ7P"),
        alias: alias("NJ7P"),
        obsolescence_init: std::num::NonZeroU8::new(6).unwrap(),
        min_quality: 10,
        max_destinations: NonZeroUsize::new(200).unwrap(),
        inp3: Some(Inp3Params::default()),
    }
}

fn table() -> Table<u8> {
    Table::new(params())
}

const PORT: Port = Port { quality: Quality::MAX, normalize: false };

fn port_at(quality: u8) -> Port {
    Port { quality: q(quality), normalize: false }
}

fn entry(dst: &str, best: &str, quality: u8) -> NodesEntry {
    NodesEntry {
        destination: id(dst),
        alias: Alias::BLANK,
        best_neighbor: id(best),
        quality: Quality::new(quality),
    }
}

fn nodes(entries: Vec<NodesEntry>) -> Nodes {
    Nodes { alias: alias("RAZOR"), entries }
}

fn names(t: &Table<u8>, dst: &str) -> Vec<String> {
    let aliases =
        t.destinations.get(&id(dst)).map(|d| d.aliases().map(|a| a.to_string()).collect());
    aliases.unwrap_or_default()
}

fn named(dst: &str, name: &str, best: &str, quality: u8) -> NodesEntry {
    NodesEntry { alias: alias(name), ..entry(dst, best, quality) }
}

fn qualities(t: &Table<u8>, dst: &str) -> Vec<(Via<u8>, u8)> {
    t.destinations
        .get(&id(dst))
        .map(|d| d.routes.iter().map(|r| (r.via, r.quality.get())).collect())
        .unwrap_or_default()
}

// --- quality and alias ---

#[test]
fn quality_zero_is_a_withdrawal_and_arithmetic_rounds() {
    assert_eq!(Quality::new(0), None);
    assert_eq!(q(200).through(q(192)), Some(q(150)));
    assert_eq!(q(255).through(q(255)), Some(q(254)));
    assert_eq!(q(1).through(q(100)), None, "(1 * 100 + 128) / 256 is 0");
    assert_eq!(q(1).through(q(255)), Some(q(1)), "(255 + 128) / 256 is 1");
    assert_eq!(q(150).derated(), q(100));
    assert_eq!(q(1).derated(), q(1));
    assert_eq!(q(2).derated(), q(1));
}

/// A quality shows as its number.
#[test]
fn a_quality_shows_as_its_number() {
    assert_eq!(q(200).to_string(), "200");
    assert_eq!(Quality::MAX.to_string(), "255");
}

#[test]
fn an_alias_is_six_uppercase_bytes_and_shows_trimmed() {
    assert_eq!(alias("melb").bytes(), *b"MELB  ");
    assert_eq!(alias("MELB").to_string(), "MELB");
    assert_eq!(Alias::new(""), None);
    assert_eq!(Alias::new("TOOLONG"), None);
    assert_eq!(Alias::new("A\x01"), None);
    assert!(Alias::BLANK.is_blank());
    assert_eq!(Alias::try_from(*b"NODE  ").map(|a| a.to_string()), Ok("NODE".to_string()));
    assert_eq!(format!("{:?}", alias("SYD")), "Alias(\"SYD\")");
}

// --- hearing NODES ---

#[test]
fn the_sender_becomes_a_neighbor_and_a_destination_through_itself() {
    let mut t = table();
    t.heard_nodes(via("VK2RZA", 1), port_at(200), &nodes(vec![]));
    let n = t.neighbors().next().unwrap();
    assert_eq!((n.via, n.quality, n.locked), (via("VK2RZA", 1), q(200), false));
    let d = t.find("VK2RZA").unwrap();
    assert_eq!(d.aliases().collect::<Vec<_>>(), [alias("RAZOR")]);
    assert_eq!(qualities(&t, "VK2RZA"), vec![(via("VK2RZA", 1), 200)]);
    assert_eq!(d.best().unwrap().obsolescence, count(6));
    assert_eq!(t.find("razor").map(|d| d.id), Some(id("VK2RZA")));
}

#[test]
fn a_route_heard_is_worth_the_product_rounded_and_refreshes() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let port = port_at(200);
    let heard = nodes(vec![NodesEntry { alias: alias("HIRAM"), ..entry("W1AW", "W1AW", 200) }]);
    t.heard_nodes(from, port, &heard);
    // (200 * 200 + 128) / 256 = 156.
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 156)]);
    assert_eq!(t.find("HIRAM").unwrap().id, id("W1AW"));

    t.age();
    assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, count(5));
    t.heard_nodes(from, port, &heard);
    assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, count(6));
    assert_eq!(qualities(&t, "W1AW").len(), 1, "the same neighbor refreshes, not adds");
}

#[test]
fn a_withdrawal_removes_the_route_and_passes_the_minimum_quality_gate() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    assert!(t.best(id("W1AW")).is_some());
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 0)]));
    assert_eq!(qualities(&t, "W1AW"), vec![]);
    assert!(t.find("W1AW").is_some(), "the destination waits for age()");
    t.age();
    assert!(t.find("W1AW").is_none());

    // A withdrawal of what we never had makes nothing.
    t.heard_nodes(from, PORT, &nodes(vec![entry("NOBODY", "NOBODY", 0)]));
    assert!(t.find("NOBODY").is_none());
}

#[test]
fn a_route_below_the_minimum_quality_is_not_taken() {
    let mut t = table();
    // (50 * 40 + 128) / 256 = 8, below 10.
    t.heard_nodes(via("VK2RZA", 1), port_at(50), &nodes(vec![entry("W1AW", "W1AW", 40)]));
    assert!(t.find("W1AW").is_none());
}

/// A route at exactly the minimum quality is taken.
#[test]
fn a_route_at_exactly_the_minimum_quality_is_taken() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    // (255 * 10 + 128) / 256 = 10, the minimum.
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 10)]));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 10)]);
}

/// A route only as good as the worst of three does not replace it.
#[test]
fn a_route_only_as_good_as_the_worst_does_not_replace_it() {
    let mut t = table();
    for (i, quality) in [100u8, 150, 200].into_iter().enumerate() {
        let from = via(&format!("N{i}X"), 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", quality)]));
    }
    // (255 * 100 + 128) / 256 = 100, the same as N0X's.
    t.heard_nodes(via("N3X", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 100)]));
    assert_eq!(
        qualities(&t, "W1AW"),
        vec![(via("N2X", 1), 199), (via("N1X", 1), 149), (via("N0X", 1), 100)]
    );
}

#[test]
fn our_own_broadcast_heard_again_is_nothing() {
    let mut t = table();
    t.heard_nodes(via("NJ7P", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    assert_eq!(t.neighbors().count(), 0);
    assert_eq!(t.destinations().count(), 0);
}

#[test]
fn a_route_to_us_is_skipped_and_a_route_through_us_is_a_loop() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    t.heard_nodes(
        from,
        PORT,
        &nodes(vec![entry("NJ7P", "VK2RZA", 255), entry("W1AW", "NJ7P", 255)]),
    );
    assert!(t.find("NJ7P").is_none());
    assert_eq!(qualities(&t, "W1AW"), vec![], "withdrawn: the next hop was us");
}

#[test]
fn three_routes_best_first_and_a_better_one_replaces_the_worst() {
    let mut t = table();
    for (i, quality) in [100u8, 150, 200].into_iter().enumerate() {
        let from = via(&format!("N{i}X"), 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", quality)]));
    }
    assert_eq!(
        qualities(&t, "W1AW"),
        vec![(via("N2X", 1), 199), (via("N1X", 1), 149), (via("N0X", 1), 100)]
    );
    // (255 * 120 + 128) / 256 = 120 replaces 100.
    t.heard_nodes(via("N3X", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 120)]));
    assert_eq!(
        qualities(&t, "W1AW"),
        vec![(via("N2X", 1), 199), (via("N1X", 1), 149), (via("N3X", 1), 120)]
    );
    // 50 is worse than all three: ignored.
    t.heard_nodes(via("N4X", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 50)]));
    assert_eq!(qualities(&t, "W1AW").len(), 3);
    assert!(!qualities(&t, "W1AW").iter().any(|(v, _)| *v == via("N4X", 1)));
}

#[test]
fn an_address_has_every_alias_heard_for_it() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let every = ["KZCHAT", "KZBBS", "KZNODE"];
    let heard = nodes(every.map(|name| named("KZ2X-3", name, "VK2RZA", 200)).to_vec());
    t.heard_nodes(from, PORT, &heard);
    t.heard_nodes(from, PORT, &nodes(vec![entry("KZ2X-3", "VK2RZA", 200)]));
    assert_eq!(names(&t, "KZ2X-3"), every);
    for name in every {
        assert_eq!(t.advertising(alias(name), None), Some(id("KZ2X-3")));
        assert_eq!(t.find(name).unwrap().id, id("KZ2X-3"));
    }
    let told = parse_all(&t.nodes_for(2, 236));
    let told: Vec<_> = told.iter().map(|e| (e.destination, e.alias.to_string())).collect();
    assert_eq!(
        told,
        [
            (id("KZ2X-3"), "KZCHAT".to_owned()),
            (id("KZ2X-3"), "KZBBS".to_owned()),
            (id("KZ2X-3"), "KZNODE".to_owned()),
            (id("VK2RZA"), "RAZOR".to_owned()),
        ]
    );
    t.heard_nodes(from, PORT, &Nodes { alias: Alias::BLANK, entries: vec![] });
    assert_eq!(names(&t, "VK2RZA"), ["RAZOR"]);
}

#[test]
fn an_alias_no_longer_broadcast_ages_as_a_route_does_and_the_last_one_stays() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let hears = |t: &mut Table<u8>, name| {
        t.heard_nodes(from, PORT, &nodes(vec![named("W1AW", name, "VK2RZA", 200)]));
    };
    hears(&mut t, "HIRAM");
    for _ in 0..5 {
        t.age();
        hears(&mut t, "NEWONE");
        assert_eq!(names(&t, "W1AW"), ["NEWONE", "HIRAM"]);
    }
    t.age();
    assert_eq!(names(&t, "W1AW"), ["NEWONE"]);
    assert_eq!(t.advertising(alias("HIRAM"), None), None);
    for _ in 0..10 {
        t.age();
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "VK2RZA", 200)]));
    }
    assert_eq!(names(&t, "W1AW"), ["NEWONE"]);
    hears(&mut t, "HIRAM");
    assert_eq!(names(&t, "W1AW"), ["HIRAM"]);
}

#[test]
fn an_alias_is_taken_from_the_node_itself_or_the_neighbor_on_the_best_route() {
    let mut t = table();
    let (best, worse) = (via("VK2RZA", 1), via("VK3ABC", 1));
    t.heard_nodes(worse, PORT, &nodes(vec![named("W1AW", "FIRST", "K1A", 100)]));
    assert_eq!(names(&t, "W1AW"), ["FIRST"], "the only word there is");
    t.heard_nodes(best, PORT, &nodes(vec![named("W1AW", "HIRAM", "K1A", 200)]));
    assert_eq!(names(&t, "W1AW"), ["FIRST", "HIRAM"]);
    t.heard_nodes(worse, PORT, &nodes(vec![named("W1AW", "OTHER", "K1A", 100)]));
    assert_eq!(names(&t, "W1AW"), ["FIRST", "HIRAM"]);
    t.heard_nodes(best, PORT, &nodes(vec![named("W1AW", "LOOP", "NJ7P", 200)]));
    assert_eq!(names(&t, "W1AW"), ["FIRST", "HIRAM"], "our own word come back");
    let itself = Nodes { alias: alias("LEAGUE"), entries: vec![] };
    t.heard_nodes(via("W1AW", 2), port_at(50), &itself);
    assert_eq!(names(&t, "W1AW"), ["FIRST", "HIRAM", "LEAGUE"]);
}

fn tells_the_others(ring: &mut [Table<u8>; 3], teller: usize, from: Via<u8>) {
    ring[teller].age();
    let frames = ring[teller].nodes_for(2, 236);
    let heard: Vec<_> = frames.iter().map(|frame| Nodes::parse(frame).unwrap()).collect();
    let others = ring.iter_mut().enumerate().filter(|(hearer, _)| *hearer != teller);
    others
        .for_each(|(_, t)| heard.iter().for_each(|nodes| t.heard_nodes(from, port_at(200), nodes)));
}

#[test]
fn a_name_given_up_is_forgotten_by_nodes_that_hear_it_in_a_ring() {
    let calls = ["K1A", "K2B", "K3C"];
    let mut ring = calls
        .map(|call| Table::<u8>::new(Params { node: id(call), alias: alias(call), ..params() }));
    let mut round = |name: Option<&str>| {
        if let Some(name) = name {
            let itself = Nodes { alias: alias(name), entries: vec![] };
            ring[0].heard_nodes(via("W1AW", 1), port_at(200), &itself);
        }
        for (teller, call) in calls.iter().enumerate() {
            tells_the_others(&mut ring, teller, via(call, 1));
        }
        ring.each_ref().map(|t| names(t, "W1AW"))
    };
    round(Some("HIRAM"));
    assert_eq!(round(Some("HIRAM")), [["HIRAM"], ["HIRAM"], ["HIRAM"]]);
    for _ in 0..20 {
        round(Some("NEWONE"));
    }
    assert_eq!(round(Some("NEWONE")), [["NEWONE"], ["NEWONE"], ["NEWONE"]]);
}

#[test]
fn an_address_has_at_most_sixteen_aliases() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let heard = |of: std::ops::Range<u8>| {
        nodes(of.map(|n| named("W1AW", &format!("N{n}"), "VK2RZA", 200)).collect())
    };
    let called = |of: std::ops::Range<u8>| of.map(|n| format!("N{n}")).collect::<Vec<_>>();
    t.heard_nodes(from, PORT, &heard(0..20));
    assert_eq!(names(&t, "W1AW"), called(0..16));
    t.age();
    t.heard_nodes(from, PORT, &heard(20..21));
    assert_eq!(names(&t, "W1AW"), [called(20..21), called(0..15)].concat());
}

#[test]
fn an_alias_heard_in_a_rif_lasts_three_refreshes_and_is_told_on() {
    let mut t = table();
    let (from, to) = (via("VK2RZA", 1), via("N7LEM", 2));
    interlinked(&mut t, from, peer(20));
    interlinked(&mut t, to, peer(20));
    let says = |name| Rip { options: vec![RipOption::Alias(alias(name))], ..rip("KZ2X-3", 1, 100) };
    t.heard_rif(from, &rif(vec![says("KZBBS"), says("KZCHAT")]));
    let told = |t: &mut Table<u8>, news| -> Vec<_> {
        let rips = rifs_to(t, to, news, Scope::Everything, 236).into_iter().flat_map(|r| r.rips);
        rips.filter(|r| r.node == id("KZ2X-3")).filter_map(|r| r.alias()).collect()
    };
    assert_eq!(told(&mut t, News::New), [alias("KZBBS"), alias("KZCHAT")]);
    t.refresh(to);
    assert_eq!(told(&mut t, News::Repeated), [alias("KZBBS"), alias("KZCHAT")]);
    for _ in 0..2 {
        t.age_inp3_aliases();
        t.age();
        t.heard_rif(from, &rif(vec![says("KZCHAT")]));
        assert_eq!(names(&t, "KZ2X-3"), ["KZCHAT", "KZBBS"]);
    }
    t.age_inp3_aliases();
    assert_eq!(names(&t, "KZ2X-3"), ["KZCHAT"]);
    for _ in 0..5 {
        t.age_inp3_aliases();
    }
    assert_eq!(names(&t, "KZ2X-3"), ["KZCHAT"]);
    assert_eq!(told(&mut t, News::Better), []);
    t.heard_rif(from, &rif(vec![says("KZBBS")]));
    assert_eq!(told(&mut t, News::New), [alias("KZBBS")], "given up here, and so by the neighbor");
}

// --- the other end's quality ---

#[test]
fn linbpq_takes_255_as_254_for_an_indirect_route_but_not_an_application() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(
        from,
        PORT,
        &nodes(vec![entry("W1AW", "W1AW", 255), entry("BBS", "VK2RZA", 255)]),
    );
    // Indirect: (255 * 254 + 128) / 256 = 253.  The sender's own
    // application: (255 * 255 + 128) / 256 = 254.
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 253)]);
    assert_eq!(qualities(&t, "BBS"), vec![(from, 254)]);
}

#[test]
fn the_other_end_is_learned_from_our_own_entry_once_and_raised_by_indirect_routes() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P", "NJ7P", 150)]));
    assert_eq!(t.neighbors().next().unwrap().other_end, OtherEnd::Learned(Some(q(150))));
    // Taken once: a later entry for us does not lower it.
    t.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
    assert_eq!(t.neighbors().next().unwrap().other_end, OtherEnd::Learned(Some(q(150))));
    // The best indirect route heard raises it.
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 180)]));
    assert_eq!(t.neighbors().next().unwrap().other_end, OtherEnd::Learned(Some(q(180))));
    // An entry for us whose next hop is not us says nothing.
    let mut fresh = table();
    fresh.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P", "K1A", 150)]));
    assert_eq!(fresh.neighbors().next().unwrap().other_end, OtherEnd::Unknown);
}

#[test]
fn a_normalizing_port_rescales_by_the_other_end_and_caps_at_the_neighbor() {
    let from = via("VK2RZA", 1);
    let port = Port { quality: q(200), normalize: true };
    let mut t = table();
    // Other end thinks 100 of us; it advertises W1AW at 150:
    // (200 * 150 + 128) / 256 = 117, then 117 * 200 / 150 = 156.
    t.heard_nodes(from, port, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
    t.heard_nodes(from, port, &nodes(vec![entry("W1AW", "W1AW", 150)]));
    // Hearing 150 raised other_end to 150 first: 117 * 200 / 150.
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 156)]);

    // Capped at the neighbor's own quality.
    let mut t = table();
    t.heard_nodes(from, port, &nodes(vec![entry("NJ7P", "NJ7P", 20)]));
    t.heard_nodes(from, port, &nodes(vec![entry("W1AW", "W1AW", 30)]));
    // other_end rises to 30; (200 * 30 + 128) / 256 = 23; 23 * 200 / 30 = 153.
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 153)]);
    t.heard_nodes(from, port, &nodes(vec![entry("W2AW", "W2AW", 200)]));
    // other_end 200; (200 * 200 + 128) / 256 = 156; 156 * 200 / 200 = 156.
    // But W1AW's earlier route stands; now cap: other_end 200 and a
    // route at 250: (200 * 250 + 128) / 256 = 195; 195 * 200 / 250 = 156.
    t.heard_nodes(from, port, &nodes(vec![entry("W3AW", "W3AW", 250)]));
    // other_end rose to 250: 195 * 200 / 250 = 156.
    assert_eq!(qualities(&t, "W3AW"), vec![(from, 156)]);

    // A port that does not normalize takes the product as is.
    let mut t = table();
    let plain = port_at(200);
    t.heard_nodes(from, plain, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
    t.heard_nodes(from, plain, &nodes(vec![entry("W1AW", "W1AW", 150)]));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 117)]);
}

#[test]
fn a_nodes_broadcast_restores_a_neighbor_whose_link_was_lost_to_the_ports_quality() {
    let mut t = table();
    let from = via("W1AW", 1);
    let port = port_at(200);
    let heard = nodes(vec![entry("W3AW", "W3AW", 255)]);
    t.heard_nodes(from, port, &heard);
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 200)]);
    assert_eq!(qualities(&t, "W3AW"), vec![(from, 198)]);

    t.link_lost(from);
    t.link_lost(from);
    assert_eq!(t.neighbors().next().unwrap().quality, q(88));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 88)]);
    assert_eq!(qualities(&t, "W3AW"), vec![(from, 88)]);

    t.heard_nodes(from, port, &heard);
    assert_eq!(t.neighbors().next().unwrap().quality, q(200));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 200)]);
    assert_eq!(qualities(&t, "W3AW"), vec![(from, 198)]);
}

// --- locks and eviction ---

#[test]
fn a_locked_route_is_configured_and_nothing_heard_moves_it() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.lock(from, q(220));
    let n = t.neighbors().next().unwrap();
    assert!(n.locked);
    assert_eq!(n.quality, q(220));
    let d = t.find("VK2RZA").unwrap();
    assert!(d.locked);
    assert_eq!(d.best().unwrap().obsolescence, Obsolescence::Locked);

    // Its own NODES does not change the locked destination.
    t.heard_nodes(from, port_at(10), &nodes(vec![entry("VK2RZA", "VK2RZA", 5)]));
    assert_eq!(qualities(&t, "VK2RZA"), vec![(from, 220)]);
    assert_eq!(names(&t, "VK2RZA"), ["RAZOR"], "the alias is learned");
    for _ in 0..300 {
        t.age();
    }
    assert_eq!(qualities(&t, "VK2RZA"), vec![(from, 220)]);
    t.link_lost(from);
    assert_eq!(qualities(&t, "VK2RZA"), vec![(from, 220)]);
    assert_eq!(t.neighbors().next().unwrap().quality, q(220));
}

#[test]
fn a_route_configured_to_a_node_takes_the_place_of_the_netrom_routes_learned() {
    let mut t = table();
    let configured = via("N0X", 1);
    for (neighbor, quality) in [("N1X", 100), ("N2X", 150), ("N3X", 200)] {
        t.heard_nodes(via(neighbor, 1), PORT, &nodes(vec![entry("N0X", "N0X", quality)]));
    }
    interlinked(&mut t, via("N1X", 1), peer(10));
    t.heard_rif(via("N1X", 1), &rif(vec![rip("N0X", 1, 1)]));
    t.lock(configured, q(50));
    assert_eq!(qualities(&t, "N0X"), vec![(configured, 50)]);
    assert_eq!(inp3(&t, "N0X"), vec![(via("N1X", 1), 1, 11)]);

    let on_another_port = via("N0X", 2);
    t.lock(on_another_port, q(60));
    assert_eq!(qualities(&t, "N0X"), vec![(on_another_port, 60), (configured, 50)]);
}

#[test]
fn a_locked_route_is_never_the_one_replaced_and_a_withdrawal_leaves_it() {
    let mut t = table();
    let locked = via("N0X", 1);
    t.lock(locked, q(50));
    let d = t.destinations.get_mut(&id("N0X")).unwrap();
    d.locked = false; // Learn about it, but keep its locked route.
    t.heard_nodes(via("N1X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 100)]));
    t.heard_nodes(via("N2X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 200)]));
    // 60 beats the locked 50, but the locked route stays: it must
    // beat the worst unlocked, 100.
    t.heard_nodes(via("N3X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 60)]));
    assert_eq!(
        qualities(&t, "N0X"),
        vec![(via("N2X", 1), 199), (via("N1X", 1), 100), (locked, 50)]
    );
    t.heard_nodes(via("N3X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 120)]));
    assert_eq!(
        qualities(&t, "N0X"),
        vec![(via("N2X", 1), 199), (via("N3X", 1), 120), (locked, 50)]
    );
    t.heard_nodes(locked, PORT, &nodes(vec![entry("N0X", "N0X", 0)]));
    assert_eq!(qualities(&t, "N0X").last(), Some(&(locked, 50)));
    assert_eq!(t.find("N0X").unwrap().routes[2].obsolescence, Obsolescence::Locked);
}

#[test]
fn a_full_table_evicts_the_worst_idle_unlocked_destination_or_takes_nothing() {
    let mut t = Table::new(Params { max_destinations: NonZeroUsize::new(3).unwrap(), ..params() });
    let from = via("VK2RZA", 1);
    // The sender is one; two more fill it.
    t.heard_nodes(from, PORT, &nodes(vec![entry("LOW", "LOW", 50), entry("HIGH", "HIGH", 200)]));
    assert_eq!(t.destinations().count(), 3);
    t.heard_nodes(from, PORT, &nodes(vec![entry("NEW", "NEW", 100)]));
    assert!(t.find("LOW").is_none(), "the worst went");
    assert!(t.find("NEW").is_some());

    // Active and locked destinations stay; the sender itself is
    // the only idle one and goes.
    t.set_active(&[id("NEW")].into());
    t.destinations.get_mut(&id("HIGH")).unwrap().locked = true;
    t.heard_nodes(from, PORT, &nodes(vec![entry("NEWER", "NEWER", 100)]));
    assert!(t.find("NEWER").is_some());
    assert!(t.find("VK2RZA").is_none());
    // Now nothing is evictable: the entry is not taken.
    t.set_active(&[id("NEW"), id("NEWER")].into());
    t.heard_nodes(from, PORT, &nodes(vec![entry("NEWEST", "NEWEST", 100)]));
    assert!(t.find("NEWEST").is_none());
    assert_eq!(t.destinations().count(), 3);
}

#[test]
fn eviction_takes_a_destination_with_no_routes_before_any_with() {
    let mut t = Table::new(Params { max_destinations: NonZeroUsize::new(2).unwrap(), ..params() });
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 0)]));
    assert!(t.find("W1AW").is_some());
    t.heard_nodes(from, PORT, &nodes(vec![entry("NEW", "NEW", 20)]));
    assert!(t.find("W1AW").is_none());
    assert!(t.find("VK2RZA").is_some());
}

// --- ageing, link loss ---

#[test]
fn ageing_forgets_routes_at_zero_and_destinations_not_in_use() {
    let mut t =
        Table::new(Params { obsolescence_init: std::num::NonZeroU8::new(2).unwrap(), ..params() });
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    t.set_active(&[id("W1AW")].into());
    t.age();
    assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, count(1));
    t.age();
    assert_eq!(qualities(&t, "W1AW"), vec![]);
    assert!(t.find("W1AW").is_some(), "active: kept with no routes");
    assert!(t.find("VK2RZA").is_none(), "idle: gone");
    t.set_active(&BTreeSet::new());
    t.age();
    assert!(t.find("W1AW").is_none());
}

fn neighbors(t: &Table<u8>) -> Vec<Via<u8>> {
    t.neighbors().map(|n| n.via).collect()
}

#[test]
fn a_neighbor_goes_with_the_last_route_through_it() {
    let mut t = Table::new(Params { obsolescence_init: NonZeroU8::new(2).unwrap(), ..params() });
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![]));
    t.age();
    t.forget_unused_neighbors(|_| false);
    assert_eq!(neighbors(&t), [from]);
    t.age();
    t.forget_unused_neighbors(|_| false);
    assert_eq!(neighbors(&t), []);
}

#[test]
fn a_neighbor_no_route_goes_through_stays_if_it_is_configured_linked_or_an_inp3_one() {
    let mut t = table();
    let (configured, linked) = (via("K1A", 1), via("K2B", 1));
    let (measured, unused) = (via("K3C", 1), via("K4D", 1));
    t.lock(configured, q(200));
    interlinked(&mut t, measured, peer(10));
    for from in [linked, unused] {
        t.learn(from.id, from, PORT);
        assert!(t.forget(from.id));
    }
    assert_eq!(neighbors(&t), [configured, linked, measured, unused]);
    t.forget_unused_neighbors(|via| via == linked);
    assert_eq!(neighbors(&t), [configured, linked, measured]);
    t.interlink_lost(measured);
    t.forget_unused_neighbors(|_| false);
    assert_eq!(neighbors(&t), [configured]);
}

#[test]
fn a_neighbor_an_inp3_route_went_through_is_forgotten_once_its_interlink_is_lost() {
    let mut t = table();
    let from = via("K1A", 1);
    interlinked(&mut t, from, peer(10));
    t.heard_rif(from, &rif(vec![rip("W1AW", 1, 100)]));
    t.forget_unused_neighbors(|_| false);
    assert_eq!(neighbors(&t), [from]);
    t.interlink_lost(from);
    t.forget_unused_neighbors(|_| false);
    assert_eq!(neighbors(&t), []);
}

#[test]
fn a_lost_link_derates_the_neighbor_and_its_routes_so_another_way_wins() {
    let mut t = table();
    let n1 = via("VK2RZA", 1);
    let n2 = via("VK3ABC", 2);
    t.heard_nodes(n1, port_at(150), &nodes(vec![]));
    t.heard_nodes(n2, port_at(200), &nodes(vec![]));
    t.heard_nodes(n1, port_at(150), &nodes(vec![entry("W1AW", "W1AW", 255)]));
    t.heard_nodes(n2, port_at(200), &nodes(vec![entry("W1AW", "W1AW", 170)]));
    // n1: (150 * 254 + 128) / 256 = 149; n2: (200 * 170 + 128) / 256 = 133.
    assert_eq!(qualities(&t, "W1AW"), vec![(n1, 149), (n2, 133)]);
    t.link_lost(n1);
    assert_eq!(t.neighbors().next().unwrap().quality, q(100));
    assert_eq!(qualities(&t, "W1AW"), vec![(n2, 133), (n1, 99)]);
    assert_eq!(t.best(id("W1AW")).unwrap().via, n2);
    // Derating stops at 1.
    for _ in 0..20 {
        t.link_lost(n1);
    }
    assert_eq!(qualities(&t, "W1AW")[1], (n1, 1));
}

// --- advertising ---

fn parse_all(frames: &[Vec<u8>]) -> Vec<NodesEntry> {
    frames.iter().flat_map(|f| Nodes::parse(f).unwrap().entries).collect()
}

#[test]
fn what_is_advertised_is_each_best_route_with_same_port_routes_adjusted() {
    let mut t = table();
    let n1 = via("VK2RZA", 1);
    let n2 = via("VK3ABC", 2);
    t.heard_nodes(n1, port_at(200), &nodes(vec![]));
    t.heard_nodes(n2, port_at(200), &nodes(vec![]));
    t.heard_nodes(
        n1,
        port_at(200),
        &nodes(vec![
            NodesEntry { alias: alias("HIRAM"), ..entry("W1AW", "W1AW", 230) },
            entry("LOW", "LOW", 12),
        ]),
    );
    // W1AW: (200 * 230 + 128) / 256 = 180 via n1.  LOW: 9, below 10, not taken.
    assert_eq!(
        parse_all(&t.nodes_for(2, 236)),
        vec![
            NodesEntry {
                destination: id("VK2RZA"),
                alias: alias("RAZOR"),
                best_neighbor: id("VK2RZA"),
                quality: Quality::new(200),
            },
            NodesEntry {
                destination: id("VK3ABC"),
                alias: alias("RAZOR"),
                best_neighbor: id("VK3ABC"),
                quality: Quality::new(179),
            },
            NodesEntry {
                destination: id("W1AW"),
                alias: alias("HIRAM"),
                best_neighbor: id("VK2RZA"),
                quality: Quality::new(180),
            },
        ]
    );
    // On port 1 the routes via n1 are the same-port ones: 200 -> 179, 180 -> 161.
    let on_port_1 = parse_all(&t.nodes_for(1, 236));
    assert_eq!(
        on_port_1.iter().map(|e| e.quality.unwrap().get()).collect::<Vec<_>>(),
        vec![179, 200, 161]
    );
    // The sender's alias in every frame is ours.
    let frames = t.nodes_for(1, 236);
    assert_eq!(Nodes::parse(&frames[0]).unwrap().alias, alias("NJ7P"));
}

#[test]
fn an_empty_table_advertises_that_it_is_alive_and_never_itself() {
    let t = table();
    let alive = Nodes { alias: alias("NJ7P"), entries: vec![] };
    assert_eq!(t.nodes_for(1, 236), vec![alive.encode()]);

    let mut t = table();
    t.lock(via("NJ7P", 1), q(255));
    assert_eq!(parse_all(&t.nodes_for(2, 236)), vec![]);
}

#[test]
fn another_alias_for_the_nodes_address_is_an_entry_beside_the_one_it_was_configured_with() {
    let mut t = table();
    t.advertise(id("NJ7P"), alias("NJCHAT"), q(200));
    t.advertise(id("NJ7P"), alias("NJBBS"), q(200));
    let own = |alias: &str| NodesEntry {
        destination: id("NJ7P"),
        alias: Alias::new(alias).unwrap(),
        best_neighbor: id("NJ7P"),
        quality: Some(Quality::MAX),
    };
    let nodes = Nodes { alias: alias("NJ7P"), entries: vec![own("NJBBS"), own("NJCHAT")] };
    assert_eq!(t.nodes_for(1, 236), vec![nodes.encode()]);
    assert_eq!(t.alias(), alias("NJ7P"));
    assert_eq!(t.advertised_here(alias("NJBBS")), Some(id("NJ7P")));

    t.withdraw(id("NJ7P"), alias("NJCHAT"));
    t.withdraw(id("NJ7P"), alias("NJBBS"));
    assert_eq!(t.nodes_for(1, 236), vec![Nodes { alias: alias("NJ7P"), entries: vec![] }.encode()]);
    assert!(t.is_our_own(id("NJ7P")), "the node is still itself");
}

#[test]
fn a_node_configured_with_no_alias_goes_by_the_first_of_those_advertised_for_its_address() {
    let mut t: Table<u8> = Table::new(Params { alias: Alias::BLANK, ..table().params().clone() });
    t.advertise(id("NJ7P"), alias("NJCHAT"), q(200));
    t.advertise(id("NJ7P"), alias("NJBBS"), q(200));
    let heard = Nodes::parse(&t.nodes_for(1, 236)[0]).unwrap();
    assert_eq!(heard.alias, alias("NJBBS"));
    assert_eq!(heard.entries.iter().map(|e| e.alias).collect::<Vec<_>>(), [alias("NJCHAT")]);
    t.withdraw(id("NJ7P"), alias("NJBBS"));
    assert_eq!(t.nodes_for(1, 236), [Nodes { alias: alias("NJCHAT"), entries: vec![] }.encode()]);
    t.withdraw(id("NJ7P"), alias("NJCHAT"));
    assert_eq!(t.alias(), Alias::BLANK);
}

#[test]
fn every_alias_of_an_address_is_advertised_at_its_own_quality_until_it_is_withdrawn() {
    let mut t = table();
    for (name, quality) in [("KZCHAT", 255), ("KZBBS", 200), ("KZNODE", 150), ("KZBBS", 180)] {
        t.advertise(id("KZ2X-3"), alias(name), q(quality));
    }
    let advertised = |t: &Table<u8>| -> Vec<_> {
        let entries = parse_all(&t.nodes_for(1, 236)).into_iter();
        entries.map(|e| (e.destination, e.alias, e.quality)).collect()
    };
    let entry = |name, quality| (id("KZ2X-3"), alias(name), Some(q(quality)));
    assert_eq!(advertised(&t), [entry("KZBBS", 180), entry("KZCHAT", 255), entry("KZNODE", 150)]);
    let here = |t: &Table<u8>, name| t.advertised_here(alias(name));
    assert_eq!(here(&t, "KZBBS"), Some(id("KZ2X-3")));

    t.withdraw(id("KZ2X-3"), alias("KZBBS"));
    assert_eq!(advertised(&t), [entry("KZCHAT", 255), entry("KZNODE", 150)]);
    assert_eq!(here(&t, "KZBBS"), None);
    t.withdraw(id("KZ2X-3"), alias("KZCHAT"));
    t.withdraw(id("KZ2X-3"), alias("KZNODE"));
    assert_eq!(advertised(&t), []);
}

#[test]
fn every_alias_of_an_address_is_told_to_the_inp3_neighbors() {
    let mut t = table();
    let b = via("N1X", 1);
    interlinked(&mut t, b, peer(10));
    for (address, name) in [("NJ7P", "NJCHAT"), ("KZ2X-3", "KZCHAT"), ("KZ2X-3", "KZBBS")] {
        t.advertise(id(address), alias(name), q(200));
    }
    t.refresh(b);
    let rif = t.next_rif(b, News::Repeated, Scope::Everything, 236).expect("a RIF");
    let told: Vec<_> = rif.rips.iter().map(|rip| (rip.node, rip.alias())).collect();
    let named = |address, name| (id(address), Some(alias(name)));
    assert_eq!(
        told,
        [
            named("KZ2X-3", "KZBBS"),
            named("KZ2X-3", "KZCHAT"),
            named("NJ7P", "NJCHAT"),
            named("KZ2X-3", "KZBBS"),
            named("KZ2X-3", "KZCHAT"),
            named("NJ7P", "NJ7P"),
            named("NJ7P", "NJCHAT"),
        ]
    );
}

#[test]
fn what_a_neighbor_thinks_of_us_is_learned_though_our_address_has_another_alias() {
    let mut t = table();
    t.advertise(id("NJ7P"), alias("NJCHAT"), q(200));
    t.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
    let mut plain = table();
    plain.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
    let other_end = |t: &Table<u8>| t.neighbors().next().unwrap().clone();
    assert_eq!(other_end(&t), other_end(&plain));
    assert_ne!(other_end(&t), Neighbor::new(via("VK2RZA", 1), PORT.quality));
}

#[test]
fn an_alias_advertised_here_is_the_nodes_or_an_applications() {
    let mut t = table();
    t.advertise(id("NJ7P-2"), alias("BBS"), q(200));
    t.advertise(id("NJ7P-3"), alias("CHAT"), q(200));
    let here = |name| t.advertised_here(alias(name));
    assert_eq!(
        ["BBS", "CHAT", "NJ7P", "HIRAM"].map(here),
        [Some(id("NJ7P-2")), Some(id("NJ7P-3")), Some(id("NJ7P")), None]
    );
}

#[test]
fn an_alias_is_the_node_advertising_it_with_the_best_route() {
    let mut t = table();
    let (near, far, inp3) = (via("VK2RZA", 1), via("VK3ABC", 1), via("VK4XYZ", 2));
    let of = |dst, name, quality| NodesEntry { alias: alias(name), ..entry(dst, dst, quality) };
    t.heard_nodes(near, PORT, &nodes(vec![of("W1AW", "BBS", 100), of("K1A", "BBS", 200)]));
    t.heard_nodes(far, PORT, &nodes(vec![of("W1AW", "BBS", 150), of("K2B", "CHAT", 250)]));
    assert_eq!(t.advertising(alias("BBS"), None), Some(id("K1A")));
    assert_eq!(t.advertising(alias("CHAT"), None), Some(id("K2B")));
    assert_eq!(t.advertising(alias("HIRAM"), None), None);

    assert_eq!(t.advertising(alias("BBS"), Some(far)), Some(id("W1AW")));
    assert_eq!(t.advertising(alias("CHAT"), Some(near)), None);
    assert_eq!(t.advertising(alias("BBS"), Some(via("VK2RZA", 2))), None);

    interlinked(&mut t, inp3, peer(10));
    let told = |node, name, time| Rip {
        options: vec![RipOption::Alias(alias(name))],
        ..rip(node, 2, time)
    };
    t.heard_rif(inp3, &rif(vec![told("W1AW", "BBS", 300), told("K2B", "CHAT", 100)]));
    assert_eq!(t.advertising(alias("BBS"), None), Some(id("W1AW")), "INP3 before NET/ROM");
    assert_eq!(t.advertising(alias("BBS"), Some(inp3)), Some(id("W1AW")));
    assert_eq!(t.advertising(alias("BBS"), Some(near)), Some(id("K1A")));

    t.interlink_lost(inp3);
    assert_eq!(t.advertising(alias("BBS"), Some(inp3)), None, "a lost route is no way there");
}

#[test]
fn an_application_is_advertised_through_the_node_at_its_quality_and_is_local() {
    let mut t = table();
    t.addresses_are([id("NJ7P-2")].into());
    t.advertise(id("NJ7P-2"), alias("BBS"), Quality::MAX);
    assert!(t.is_our_own(id("NJ7P-2")));
    assert!(t.is_our_own(id("NJ7P")));
    assert!(!t.is_our_own(id("W1AW")));
    assert_eq!(
        parse_all(&t.nodes_for(1, 236)),
        vec![NodesEntry {
            destination: id("NJ7P-2"),
            alias: alias("BBS"),
            best_neighbor: id("NJ7P"),
            quality: Some(Quality::MAX),
        }],
        "the node itself is never an entry"
    );
    // A frame for the application is for us, and a frame from it
    // makes no destination.
    assert!(matches!(t.route(frame("W1AW", "NJ7P-2", 7)), Routed::Local(_)));
    t.route(frame("NJ7P-2", "W1AW", 7));
    assert!(t.find("NJ7P-2").is_none());
    // What a neighbor says of the way to our application is not
    // taken.
    t.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![entry("NJ7P-2", "K1A", 200)]));
    assert!(t.find("NJ7P-2").is_none());
    // Applications come first, before what was learned.
    t.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    let advertised: Vec<_> =
        parse_all(&t.nodes_for(2, 236)).into_iter().map(|e| e.destination).collect();
    assert_eq!(advertised, vec![id("NJ7P-2"), id("VK2RZA"), id("W1AW")]);
    t.withdraw(id("NJ7P-2"), alias("BBS"));
    assert!(t.is_our_own(id("NJ7P-2")), "whatever is advertised there");
    assert_eq!(parse_all(&t.nodes_for(1, 236)).len(), 2);
}

#[test]
fn a_nodes_broadcast_of_our_own_has_our_applications_and_nothing_learned() {
    let mut t = table();
    t.addresses_are([id("NJ7P-2")].into());
    t.advertise(id("NJ7P-2"), alias("BBS"), q(200));
    t.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    let learned: Vec<_> = t.destinations().map(|d| d.id).collect();
    assert_eq!(learned, [id("VK2RZA"), id("W1AW")]);

    let own = b"\xffNJ7P  \
        \x9c\x94\x6e\xa0\x40\x40\x64\
        BBS   \
        \x9c\x94\x6e\xa0\x40\x40\x60\
        \xc8";
    assert_eq!(t.own_nodes(236), [own.to_vec()]);
}

#[test]
fn a_nodes_broadcast_of_our_own_with_no_application_says_the_node_is_alive() {
    let mut t = table();
    t.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![]));
    assert_eq!(t.own_nodes(236), [b"\xffNJ7P  ".to_vec()]);
}

#[test]
fn a_frame_from_a_node_teaches_the_way_it_came() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.learn(id("W1AW"), from, port_at(150));
    assert_eq!(t.neighbors().next().unwrap().quality, q(150));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 150)]);
    // Heard again: refreshed, not doubled; a known neighbor keeps
    // its quality.
    t.age();
    t.learn(id("W1AW"), from, port_at(10));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 150)]);
    assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, count(6));
    // Not ourselves, not our applications, not a locked destination.
    t.learn(id("NJ7P"), from, PORT);
    assert!(t.find("NJ7P").is_none());
    t.lock(via("K1A", 2), q(200));
    t.learn(id("K1A"), from, PORT);
    assert_eq!(qualities(&t, "K1A"), vec![(via("K1A", 2), 200)]);
}

#[test]
fn a_frame_renews_the_way_a_broadcast_taught_and_leaves_it_its_quality() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, port_at(200), &nodes(vec![entry("W1AW", "W7XYZ", 128)]));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 100)]);
    t.age();
    assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, count(5));
    t.learn(id("W1AW"), from, port_at(200));
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 100)]);
    assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, count(6));
}

#[test]
fn a_same_port_route_at_quality_one_is_still_advertised_at_one() {
    let mut t = Table::new(Params { min_quality: 1, ..params() });
    t.heard_nodes(via("VK2RZA", 1), port_at(1), &nodes(vec![]));
    let entries = parse_all(&t.nodes_for(1, 236));
    assert_eq!(entries[0].quality, Quality::new(1));
}

// --- routing frames ---

fn frame(origin: &str, destination: &str, ttl: u8) -> Frame {
    Frame::new(
        NetworkHeader::new(NodeAddress::from(id(origin)), NodeAddress::from(id(destination)), ttl),
        &TransportHeader::new(1, 2, 0, 0, Opcode::Information),
        b"hi",
    )
}

#[test]
fn a_frame_for_us_is_local_and_its_origin_becomes_a_destination() {
    let mut t = table();
    let f = frame("W1AW", "NJ7P", 7);
    assert_eq!(t.route(f.clone()), Routed::Local(f));
    let d = t.find("W1AW").unwrap();
    assert_eq!(qualities(&t, "W1AW"), vec![]);
    assert_eq!(d.aliases().count(), 0);
    // Our own frames make no destination for us.
    t.route(frame("NJ7P", "W1AW", 7));
    assert!(t.find("NJ7P").is_none());
}

#[test]
fn a_frame_for_another_node_is_forwarded_one_hop_older_or_dropped() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("VK3ABC", "VK3ABC", 200)]));
    match t.route(frame("W1AW", "VK3ABC", 5)) {
        Routed::Forward { via, frame } => {
            assert_eq!(via, from);
            assert_eq!(frame.network.ttl(), 4);
            assert_eq!(frame.info(), b"hi");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(t.route(frame("W1AW", "VK3ABC", 1)), Routed::Expired);
    assert_eq!(t.route(frame("W1AW", "NOBODY", 5)), Routed::NoRoute);
    assert_eq!(t.route(frame("W1AW", "NOBODY", 1)), Routed::Expired);
}

#[test]
fn a_frame_from_an_unknown_origin_makes_no_destination_when_the_table_is_full() {
    let mut t = Table::new(Params { max_destinations: NonZeroUsize::new(1).unwrap(), ..params() });
    t.set_active(&[id("NONE")].into());
    t.lock(via("VK2RZA", 1), q(200));
    t.route(frame("W1AW", "NJ7P", 7));
    assert!(t.find("W1AW").is_none());
    assert!(t.find("VK2RZA").is_some());
}

// --- INP3 ---

fn ticks(n: u16) -> Duration {
    Duration::from_millis(10 * u64::from(n))
}

fn hops_and_ticks(metric: Metric) -> (u8, u16) {
    match metric {
        Metric::Reachable { time, hops } => {
            (hops.get(), u16::try_from(time.duration().as_millis() / 10).unwrap())
        }
        Metric::Unreachable => (31, 60_000),
    }
}

fn peer(transport: u16) -> Peer {
    Peer::new(ticks(transport), Some(4), Some(Duration::from_secs(90)))
}

fn rip(node: &str, hops: u8, time: u16) -> Rip {
    Rip { node: id(node), metric: Metric::new(ticks(time), hops), options: vec![] }
}

fn rif(rips: Vec<Rip>) -> Rif {
    Rif { rips }
}

fn inp3(t: &Table<u8>, dst: &str) -> Vec<(Via<u8>, u8, u16)> {
    t.destinations
        .get(&id(dst))
        .map(|d| {
            d.inp3_routes()
                .iter()
                .map(|r| {
                    let (hops, ticks) = hops_and_ticks(r.metric);
                    (r.via, hops, ticks)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn rifs_to(t: &mut Table<u8>, to: Via<u8>, news: News, scope: Scope, paclen: usize) -> Vec<Rif> {
    std::iter::from_fn(|| t.next_rif(to, news, scope, paclen)).collect()
}

fn tells(t: &mut Table<u8>, to: Via<u8>, news: News) -> Vec<(station::Id, u8, u16)> {
    told(&rifs_to(t, to, news, Scope::Everything, 236))
}

fn tells_of_our_own(t: &mut Table<u8>, to: Via<u8>, news: News) -> Vec<(station::Id, u8, u16)> {
    told(&rifs_to(t, to, news, Scope::OurOwn, 236))
}

fn repeats(t: &mut Table<u8>, to: Via<u8>) -> Vec<(station::Id, u8, u16)> {
    t.refresh(to);
    tells(t, to, News::Repeated)
}

fn interlinked(t: &mut Table<u8>, via: Via<u8>, peer: Peer) {
    t.measured(via, peer, PORT);
    let _ = tells(t, via, News::Better);
}

fn told(rifs: &[Rif]) -> Vec<(station::Id, u8, u16)> {
    rifs.iter()
        .flat_map(|r| r.rips.iter().map(|p| (p.node, hops_and_ticks(p.metric))))
        .map(|(node, (hops, ticks))| (node, hops, ticks))
        .collect()
}

#[test]
fn a_rif_from_a_measured_neighbor_makes_routes_with_our_time_added() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    // Not measured yet: nothing is taken.
    t.heard_rif(from, &rif(vec![rip("W1AW", 1, 100)]));
    assert!(t.find("W1AW").is_none());
    interlinked(&mut t, from, peer(20));
    t.heard_rif(
        from,
        &rif(vec![
            Rip { options: vec![RipOption::Alias(alias("HIRAM"))], ..rip("W1AW", 1, 100) },
            rip("NJ7P", 1, 5),
            rip("FAR", 5, 100),
            rip("SLOW", 1, 9_000),
        ]),
    );
    assert_eq!(inp3(&t, "W1AW"), vec![(from, 1, 120)]);
    assert_eq!(t.find("HIRAM").unwrap().id, id("W1AW"));
    assert!(t.find("NJ7P").is_none(), "ourselves");
    assert!(t.find("FAR").is_none(), "over max hops");
    assert!(t.find("SLOW").is_none(), "over max time once ours is added");
    assert!(matches!(t.hop(id("W1AW")), Some(Hop::Inp3(_))));
    // The neighbor is an INP3 neighbor now, at the port's quality.
    let n = t.neighbors().next().unwrap();
    assert_eq!(n.peer(), Some(peer(20)));
    assert_eq!(n.quality, Quality::MAX);
}

#[test]
fn an_alias_a_nodes_broadcast_teaches_is_told_to_the_inp3_neighbors() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let to = via("N7LEM", 2);
    interlinked(&mut t, from, peer(20));
    interlinked(&mut t, to, peer(20));
    t.heard_rif(from, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells(&mut t, to, News::New), [(id("W1AW"), 2, 120)]);

    // The alias comes of a NODES broadcast, which no RIF then
    // repeats: the neighbors are told all the same.
    t.heard_nodes(
        from,
        PORT,
        &nodes(vec![NodesEntry { alias: alias("HIRAM"), ..entry("W1AW", "VK2RZA", 200) }]),
    );
    let rif = t.next_rif(to, News::New, Scope::Everything, 256).expect("a RIF");
    assert_eq!(
        rif.rips.iter().map(|r| (r.node, r.alias())).collect::<Vec<_>>(),
        vec![(id("W1AW"), Some(alias("HIRAM")))]
    );
    assert_eq!(tells(&mut t, to, News::New), [], "told once");
}

#[test]
fn inp3_routes_are_kept_fastest_first_and_the_slowest_replaced() {
    let mut t = table();
    for (i, time) in [(0u8, 300u16), (1, 100), (2, 200)] {
        let from = via(&format!("N{i}X"), 1);
        interlinked(&mut t, from, peer(10));
        t.heard_rif(from, &rif(vec![rip("W1AW", 1, time)]));
    }
    assert_eq!(
        inp3(&t, "W1AW"),
        vec![(via("N1X", 1), 1, 110), (via("N2X", 1), 1, 210), (via("N0X", 1), 1, 310)]
    );
    let n3 = via("N3X", 1);
    interlinked(&mut t, n3, peer(10));
    t.heard_rif(n3, &rif(vec![rip("W1AW", 2, 150)]));
    assert_eq!(
        inp3(&t, "W1AW"),
        vec![(via("N1X", 1), 1, 110), (via("N3X", 1), 2, 160), (via("N2X", 1), 1, 210)]
    );
    // Same time: fewer hops first.
    t.heard_rif(n3, &rif(vec![rip("W1AW", 3, 100)]));
    assert_eq!(inp3(&t, "W1AW")[..2], [(via("N1X", 1), 1, 110), (via("N3X", 1), 3, 110)]);
    // Slower than all three: ignored.
    let n4 = via("N4X", 1);
    interlinked(&mut t, n4, peer(10));
    t.heard_rif(n4, &rif(vec![rip("W1AW", 1, 500)]));
    assert_eq!(inp3(&t, "W1AW").len(), 3);
    assert!(!inp3(&t, "W1AW").iter().any(|r| r.0 == n4));
}

#[test]
fn a_negative_rip_takes_the_route_away_at_once_be_it_the_best_or_not() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 200)]));
    // Not the best: simply gone.
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 60_000)]));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
    t.heard_rif(a, &rif(vec![rip("W1AW", 31, 100)]));
    assert_eq!(inp3(&t, "W1AW"), vec![]);
    assert_eq!(t.hop(id("W1AW")), None);
    assert!(matches!(t.route(frame("K1A", "W1AW", 7)), Routed::NoRoute));
    assert!(t.find("W1AW").is_none());
}

#[test]
fn a_negative_rip_takes_the_netrom_route_through_that_neighbor_away_too() {
    let mut t = table();
    let a = via("N0X", 1);
    interlinked(&mut t, a, peer(10));
    t.heard_nodes(a, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(t.find("W1AW").unwrap().routes.len(), 1);

    t.heard_rif(a, &rif(vec![rip("W1AW", 31, 60_000)]));
    assert!(t.find("W1AW").is_none());
}

#[test]
fn a_negative_rip_leaves_a_locked_route_alone() {
    let mut t = table();
    let a = via("N0X", 1);
    t.lock(a, Quality::new(200).unwrap());
    interlinked(&mut t, a, peer(10));
    t.heard_rif(a, &rif(vec![rip("N0X", 31, 60_000)]));
    assert_eq!(t.find("N0X").unwrap().routes.len(), 1);
    assert!(t.find("N0X").unwrap().routes[0].obsolescence == Obsolescence::Locked);
}

#[test]
fn an_inp3_route_beats_a_netrom_one_and_is_advertised_as_quality() {
    let mut t = table();
    let nr = via("VK2RZA", 1);
    let ip = via("VK3ABC", 2);
    t.heard_nodes(nr, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    assert!(matches!(t.hop(id("W1AW")), Some(Hop::Netrom(_))));
    interlinked(&mut t, ip, peer(10));
    t.heard_rif(ip, &rif(vec![rip("W1AW", 2, 190)]));
    let Some(Hop::Inp3(r)) = t.hop(id("W1AW")) else {
        panic!("INP3 first");
    };
    assert_eq!((r.via, r.metric), (ip, Metric::new(ticks(200), 2)));
    match t.route(frame("K1A", "W1AW", 7)) {
        Routed::Forward { via, .. } => assert_eq!(via, ip),
        other => panic!("{other:?}"),
    }
    // NODES says the INP3 route's worth: 254 - 200/20 = 244, and
    // 254 - 2 hops = 252, so 244.
    let e =
        parse_all(&t.nodes_for(1, 236)).into_iter().find(|e| e.destination == id("W1AW")).unwrap();
    assert_eq!((e.best_neighbor, e.quality), (id("VK3ABC"), Quality::new(244)));
    assert_eq!(inp3_quality(Metric::new(ticks(5_000), 3)), Quality::new(4));
    assert_eq!(inp3_quality(Metric::new(ticks(6_000), 3)), None, "254 - 300 is nothing");
    assert_eq!(inp3_quality(Metric::Unreachable), None);
    t.interlink_lost(ip);
    assert!(matches!(t.hop(id("W1AW")), Some(Hop::Netrom(_))));
    assert!(t.find("W1AW").is_some(), "the NET/ROM route keeps it");
}

#[test]
fn everything_told_to_a_new_neighbor_is_ours_and_every_best_route_not_its_own() {
    let mut t = table();
    t.advertise(id("NJ7P-2"), alias("BBS"), Quality::MAX);
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    t.measured(a, peer(10), PORT);
    t.measured(b, peer(10), PORT);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100), rip("N1X", 1, 50)]));
    t.heard_rif(b, &rif(vec![rip("W2AW", 2, 100)]));
    // To b: ourselves, the BBS, W1AW (via a, one hop more, our time
    // as it is: the receiver adds), not N1X (b itself), not W2AW
    // (b's own).
    assert_eq!(
        tells(&mut t, b, News::New),
        [(id("NJ7P"), 1, 1), (id("NJ7P-2"), 1, 1), (id("W1AW"), 2, 110)]
    );
    let rifs = rifs_to(&mut t, a, News::New, Scope::Everything, 236);
    assert_eq!(told(&rifs), [(id("NJ7P"), 1, 1), (id("NJ7P-2"), 1, 1), (id("W2AW"), 3, 110)]);
    assert_eq!(rifs[0].rips[1].alias(), Some(alias("BBS")), "applications go with their alias");
    assert_eq!(tells(&mut t, via("N9X", 1), News::Better), []);
}

#[test]
fn a_neighbor_is_told_nothing_until_the_interlink_is_measured() {
    let mut t = table();
    let b = via("N1X", 1);
    t.interlink(b, peer(1), PORT);
    assert_eq!(t.first_news(b, News::Better, Scope::Everything), None);
    assert_eq!(tells(&mut t, b, News::Better), []);
    t.measured(b, peer(10), PORT);
    assert_eq!(t.first_news(b, News::Worse, Scope::Everything), None);
    assert_eq!(t.first_news(b, News::New, Scope::Everything), Some(News::New));
    assert_eq!(tells(&mut t, b, News::New), [(id("NJ7P"), 1, 1)]);
    assert_eq!(t.first_news(b, News::Better, Scope::Everything), None);
}

#[test]
fn a_table_too_large_for_one_rif_is_told_a_rif_at_a_time_and_worse_news_goes_in_the_next() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("K1A", 1, 100), rip("K2B", 1, 100), rip("K3C", 1, 100)]));
    let next = |t: &mut Table<u8>| {
        let rif = t.next_rif(b, News::Better, Scope::Everything, 23);
        rif.map(|rif| told(&[rif])).unwrap_or_default()
    };
    assert_eq!(next(&mut t), [(id("K1A"), 2, 110), (id("K2B"), 2, 110)]);
    t.heard_rif(a, &rif(vec![rip("K1A", 31, 60_000), rip("K3C", 31, 60_000), rip("K4D", 1, 100)]));
    assert_eq!(t.first_news(b, News::Better, Scope::Everything), Some(News::Worse));
    assert_eq!(next(&mut t), [(id("K1A"), 31, 60_000), (id("K4D"), 2, 110)]);
    assert_eq!(next(&mut t), []);
}

#[test]
fn a_node_with_more_names_than_a_rif_holds_has_the_rest_told_in_the_next() {
    let mut t = table();
    let b = via("N1X", 1);
    interlinked(&mut t, b, peer(10));
    for name in ["ONE", "TWO", "THREE"] {
        t.advertise(id("NJ7P-2"), alias(name), q(200));
    }
    let named = |t: &mut Table<u8>, news| -> Vec<Vec<Alias>> {
        let rifs = rifs_to(t, b, news, Scope::OurOwn, 40);
        rifs.iter().map(|rif| rif.rips.iter().filter_map(Rip::alias).collect()).collect()
    };
    let (one, two, three) = (alias("ONE"), alias("TWO"), alias("THREE"));
    assert_eq!(named(&mut t, News::New), [vec![one, three], vec![two]]);
    t.refresh(b);
    assert_eq!(named(&mut t, News::Repeated), [vec![alias("NJ7P"), one], vec![three, two]]);
}

#[test]
fn a_loss_during_a_refresh_is_told_first_and_the_refresh_goes_on_from_where_it_was() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100), rip("W2AW", 1, 100), rip("W3AW", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::New).len(), 3);
    t.refresh(b);
    let next = |t: &mut Table<u8>| {
        let rif = t.next_rif(b, News::Repeated, Scope::Everything, 28);
        rif.map(|rif| told(&[rif])).unwrap_or_default()
    };
    assert_eq!(next(&mut t), [(id("NJ7P"), 1, 1)]);
    t.heard_rif(a, &rif(vec![rip("W2AW", 31, 60_000)]));
    assert_eq!(next(&mut t), [(id("W2AW"), 31, 60_000), (id("W1AW"), 2, 110)]);
    assert_eq!(next(&mut t), [(id("W3AW"), 2, 110)]);
    assert_eq!(next(&mut t), []);
}

#[test]
fn a_node_whose_fastest_route_is_lost_is_told_at_the_time_of_the_next_and_not_as_gone() {
    let mut t = table();
    let (a, b, c) = (via("N0X", 1), via("N1X", 1), via("N2X", 1));
    for neighbor in [a, b, c] {
        interlinked(&mut t, neighbor, peer(10));
    }
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 300)]));
    assert_eq!(tells(&mut t, c, News::New), [(id("W1AW"), 2, 110)]);
    t.interlink_lost(a);
    assert_eq!(tells(&mut t, c, News::Worse), [(id("W1AW"), 2, 310)]);
}

#[test]
fn a_change_of_hops_alone_waits_for_the_refresh() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::New), [(id("W1AW"), 2, 110)]);
    t.heard_rif(a, &rif(vec![rip("W1AW", 2, 100)]));
    assert_eq!(tells(&mut t, b, News::Better), []);
    assert_eq!(repeats(&mut t, b), [(id("NJ7P"), 1, 1), (id("W1AW"), 3, 110)]);
}

#[test]
fn options_are_kept_when_a_rip_has_only_an_alias_and_taken_only_from_the_best_route() {
    let mut t = table();
    let (a, b, c) = (via("N0X", 1), via("N1X", 1), via("N2X", 1));
    for neighbor in [a, b, c] {
        interlinked(&mut t, neighbor, peer(10));
    }
    let ip = |net: &str| RipOption::Ip(net.parse().unwrap());
    let hiram = RipOption::Alias(alias("HIRAM"));
    let says = |time, options: &[&RipOption]| {
        let options = options.iter().map(|&option| option.clone()).collect();
        rif(vec![Rip { options, ..rip("W1AW", 1, time) }])
    };
    let told = |t: &mut Table<u8>| -> Vec<Vec<RipOption>> {
        let rifs = rifs_to(t, c, News::New, Scope::Everything, 236);
        rifs.into_iter().flat_map(|rif| rif.rips).map(|rip| rip.options).collect()
    };
    let (first, second) = (ip("44.131.2.1/24"), ip("44.131.3.1/24"));
    t.heard_rif(a, &says(100, &[&hiram, &first]));
    assert_eq!(told(&mut t), [vec![hiram.clone(), first.clone()]]);
    t.heard_rif(a, &says(100, &[&hiram]));
    t.heard_rif(b, &says(300, &[&hiram, &second]));
    assert_eq!(t.find("W1AW").expect("a destination").options, [first]);
    assert_eq!(told(&mut t), Vec::<Vec<RipOption>>::new());
    t.heard_rif(a, &says(100, &[&second]));
    assert_eq!(told(&mut t), [vec![hiram, second]], "news as soon as it changes");
}

/// A node learned without its alias, then heard with one: what
/// it is called is news, told again as a new node, so a name
/// that arrives after the route reaches the next hop without
/// waiting for the periodic refresh.
#[test]
fn an_alias_that_arrives_after_the_route_is_told_again() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    let first = rifs_to(&mut t, b, News::New, Scope::Everything, 236);
    assert_eq!(told(&first), vec![(id("W1AW"), 2, 110)]);
    assert_eq!(first[0].rips[0].alias(), None);
    t.heard_rif(
        a,
        &rif(vec![Rip { options: vec![RipOption::Alias(alias("HIRAM"))], ..rip("W1AW", 1, 100) }]),
    );
    let again = rifs_to(&mut t, b, News::New, Scope::Everything, 236);
    assert_eq!(told(&again), vec![(id("W1AW"), 2, 110)]);
    assert_eq!(again[0].rips[0].alias(), Some(alias("HIRAM")));
}

#[test]
fn an_alias_advertised_later_is_told_as_new() {
    let mut t = table();
    let b = via("N1X", 1);
    interlinked(&mut t, b, peer(10));
    assert_eq!(tells(&mut t, b, News::New), [], "nothing new");
    t.advertise(t.params().node, alias("NEWNAM"), q(200));
    let news = rifs_to(&mut t, b, News::New, Scope::Everything, 236);
    let news: Vec<_> = news[0].rips.iter().map(|rip| (rip.node, rip.alias())).collect();
    assert_eq!(news, [(t.params().node, Some(alias("NEWNAM")))]);
}

/// A new node is news to every other neighbor, not only the
/// first one told.
#[test]
fn a_new_node_is_told_to_every_other_neighbor() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    let c = via("N2X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    interlinked(&mut t, c, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::New), vec![(id("W1AW"), 2, 110)]);
    assert_eq!(tells(&mut t, c, News::New), vec![(id("W1AW"), 2, 110)]);
    assert_eq!(tells(&mut t, a, News::New), [], "nothing goes back the way it came");
}

#[test]
fn a_route_that_changed_is_told_to_every_other_neighbor() {
    let mut t = table();
    let (a, b, c) = (via("N0X", 1), via("N1X", 1), via("N2X", 1));
    for neighbor in [a, b, c] {
        interlinked(&mut t, neighbor, peer(10));
    }
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    let to_both = |t: &mut Table<u8>, news| [b, c].map(|to| tells(t, to, news));
    let w1aw = |hops, time| vec![(id("W1AW"), hops, time)];
    assert_eq!(to_both(&mut t, News::New), [w1aw(2, 110), w1aw(2, 110)]);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 200)]));
    assert_eq!(to_both(&mut t, News::Worse), [w1aw(2, 210), w1aw(2, 210)]);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(to_both(&mut t, News::Better), [w1aw(2, 110), w1aw(2, 110)]);
    t.interlink_lost(a);
    assert_eq!(to_both(&mut t, News::Worse), [w1aw(31, 60_000), w1aw(31, 60_000)]);
}

#[test]
fn a_rip_past_our_limits_takes_away_the_inp3_route_and_leaves_the_netrom_one() {
    for past_our_limits in [rip("W1AW", 5, 100), rip("W1AW", 1, 9_000), rip("W1AW", 1, 59_995)] {
        let mut t = table();
        let (a, b) = (via("N0X", 1), via("N1X", 1));
        interlinked(&mut t, a, peer(10));
        interlinked(&mut t, b, peer(10));
        t.heard_nodes(a, port_at(200), &nodes(vec![entry("W1AW", "K1A", 192)]));
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert_eq!(tells(&mut t, b, News::Better), [(id("W1AW"), 2, 110)]);
        t.heard_rif(a, &rif(vec![past_our_limits]));
        assert_eq!(inp3(&t, "W1AW"), []);
        assert_eq!(qualities(&t, "W1AW"), [(a, 150)]);
        assert_eq!(tells(&mut t, b, News::Worse), [(id("W1AW"), 31, 60_000)]);
    }
}

#[test]
fn a_neighbor_told_of_a_route_is_told_it_has_gone_once_the_best_way_is_through_it() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::Better), [(id("W1AW"), 2, 110)]);
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 50)]));
    assert_eq!(tells(&mut t, b, News::Worse), [(id("W1AW"), 31, 60_000)]);
    assert_eq!(tells(&mut t, b, News::Worse), []);
    t.heard_rif(b, &rif(vec![rip("W1AW", 31, 50)]));
    assert_eq!(tells(&mut t, b, News::Better), [(id("W1AW"), 2, 110)]);
}

#[test]
fn a_neighbor_told_of_a_route_is_told_it_has_gone_once_it_is_past_the_neighbors_limits() {
    for past_its_limits in [rip("W1AW", 2, 100), rip("W1AW", 1, 200)] {
        let mut t = table();
        let (a, b) = (via("N0X", 1), via("N1X", 1));
        interlinked(&mut t, a, peer(10));
        interlinked(&mut t, b, Peer::new(ticks(10), Some(2), Some(ticks(150))));
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert_eq!(tells(&mut t, b, News::Better), [(id("W1AW"), 2, 110)]);
        t.heard_rif(a, &rif(vec![past_its_limits]));
        assert_eq!(tells(&mut t, b, News::Worse), [(id("W1AW"), 31, 60_000)]);
        assert_eq!(tells(&mut t, b, News::Worse), []);
    }
}

#[test]
fn a_route_we_may_use_is_not_told_to_a_neighbor_whose_limit_is_a_hop_short_of_it() {
    let mut t = table();
    let (from, to) = (via("K1A", 1), via("W1AW", 1));
    interlinked(&mut t, from, peer(10));
    t.measured(to, peer(10), PORT);
    t.heard_rif(from, &rif(vec![rip("K1A", 4, 1), rip("K2B", 3, 1)]));
    assert_eq!(inp3(&t, "K1A"), [(from, 4, 11)]);
    assert_eq!(tells(&mut t, to, News::Better), [(id("K2B"), 4, 11), (id("NJ7P"), 1, 1)]);
}

#[test]
fn the_next_inp3_route_is_the_way_there_as_soon_as_the_best_is_lost() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_nodes(a, port_at(200), &nodes(vec![entry("W1AW", "K1A", 192)]));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 200)]));
    t.interlink_lost(a);
    assert_eq!(inp3(&t, "W1AW"), [(b, 1, 210)]);
    let metric = Metric::new(ticks(210), 1);
    assert_eq!(t.hop(id("W1AW")), Some(Hop::Inp3(Inp3Route { via: b, metric })));
}

#[test]
fn new_nodes_are_told_once_and_changes_past_the_thresholds() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::New), vec![(id("W1AW"), 2, 110)]);
    assert_eq!(tells(&mut t, b, News::New), [], "told once");
    // A little slower: not worth telling.  Much slower: negative.
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 110)]));
    assert_eq!(tells(&mut t, b, News::Worse), []);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 200)]));
    assert_eq!(tells(&mut t, b, News::Worse), vec![(id("W1AW"), 2, 210)]);
    assert_eq!(tells(&mut t, b, News::Worse), []);
    // Much faster: positive.
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::Worse), []);
    assert_eq!(tells(&mut t, b, News::Better), vec![(id("W1AW"), 2, 110)]);
    // Gone: at the horizon with 31 hops, whatever the thresholds.
    t.interlink_lost(a);
    assert_eq!(tells(&mut t, b, News::Worse), vec![(id("W1AW"), 31, 60_000)]);
    assert!(t.find("W1AW").is_none());
}

fn told_of_nj7p_2(max_destinations: usize) -> (Table<u8>, Via<u8>) {
    let max_destinations = NonZeroUsize::new(max_destinations).expect("room");
    let mut t = Table::new(Params { max_destinations, ..params() });
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("NJ7P-2", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::New), [(id("NJ7P-2"), 2, 110)]);
    (t, b)
}

#[test]
fn a_destination_forgotten_is_told_negative_to_the_neighbors_once() {
    let (mut t, b) = told_of_nj7p_2(100);
    assert!(t.forget(id("NJ7P-2")));
    assert_eq!(t.find("NJ7P-2"), None);
    assert_eq!(tells(&mut t, b, News::Worse), [(id("NJ7P-2"), 31, 60_000)]);
    assert_eq!(tells(&mut t, b, News::Worse), []);
}

#[test]
fn a_destination_whose_address_becomes_ours_is_told_negative_configured_or_not() {
    let (mut t, b) = told_of_nj7p_2(100);
    t.addresses_are([id("NJ7P-2")].into());
    assert_eq!(tells(&mut t, b, News::Worse), [(id("NJ7P-2"), 31, 60_000)]);

    let (mut t, b) = told_of_nj7p_2(100);
    t.lock(via("NJ7P-2", 1), q(150));
    t.addresses_are([id("NJ7P-2")].into());
    assert_eq!(tells(&mut t, b, News::Worse), [(id("NJ7P-2"), 31, 60_000)]);
}

#[test]
fn a_destination_a_full_table_evicts_is_told_negative() {
    let (mut t, b) = told_of_nj7p_2(1);
    t.heard_rif(via("N0X", 1), &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(t.find("NJ7P-2"), None);
    assert_eq!(tells(&mut t, b, News::New), [(id("NJ7P-2"), 31, 60_000), (id("W1AW"), 2, 110)]);
}

#[test]
fn a_destination_no_neighbor_was_told_of_goes_without_a_word() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert!(t.forget(id("W1AW")));
    assert_eq!(tells(&mut t, b, News::Worse), []);
}

#[test]
fn a_destination_learned_again_before_its_loss_is_told_is_not_told_again() {
    let (mut t, b) = told_of_nj7p_2(100);
    assert!(t.forget(id("NJ7P-2")));
    t.heard_rif(via("N0X", 1), &rif(vec![rip("NJ7P-2", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::Better), []);
}

#[test]
fn an_application_is_told_negative_when_its_last_alias_is_withdrawn_but_the_node_never() {
    let mut t = table();
    let b = via("N1X", 1);
    interlinked(&mut t, b, peer(10));
    let (node, bbs) = (t.params().node, id("NJ7P-2"));
    for (address, name) in [(node, "NODE2"), (bbs, "BBS"), (bbs, "CHAT")] {
        t.advertise(address, alias(name), Quality::MAX);
    }
    assert_eq!(tells(&mut t, b, News::New), [(node, 1, 1), (bbs, 1, 1), (bbs, 1, 1)]);
    t.withdraw(node, alias("NODE2"));
    t.withdraw(bbs, alias("BBS"));
    assert_eq!(tells(&mut t, b, News::Worse), []);
    t.withdraw(bbs, alias("CHAT"));
    assert_eq!(tells(&mut t, b, News::Worse), [(bbs, 31, 60_000)]);
}

#[test]
fn an_address_an_application_is_advertised_at_is_told_as_ours_alone() {
    let (mut t, b) = told_of_nj7p_2(100);
    t.addresses_are([id("NJ7P-2")].into());
    t.advertise(id("NJ7P-2"), alias("BBS"), Quality::MAX);
    let ours = [(id("NJ7P"), 1, 1), (id("NJ7P-2"), 1, 1)];
    assert_eq!(tells(&mut t, b, News::Worse), []);
    assert_eq!(tells(&mut t, b, News::New), [(id("NJ7P-2"), 1, 1)]);
    assert_eq!(repeats(&mut t, b), ours);
}

#[test]
fn a_rif_of_our_own_has_the_node_and_its_applications_and_nothing_learned() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.addresses_are([id("NJ7P-2")].into());
    t.advertise(id("NJ7P-2"), alias("BBS"), Quality::MAX);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(tells_of_our_own(&mut t, b, News::Better), [(id("NJ7P-2"), 1, 1)]);
    t.refresh(b);
    let ours = [(id("NJ7P"), 1, 1), (id("NJ7P-2"), 1, 1)];
    assert_eq!(tells_of_our_own(&mut t, b, News::Repeated), ours);
    assert_eq!(tells_of_our_own(&mut t, via("N9X", 1), News::Better), []);
}

#[test]
fn a_rif_of_our_own_says_an_application_is_gone_and_not_that_a_learned_node_is() {
    let mut t = table();
    let (a, b) = (via("N0X", 1), via("N1X", 1));
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("NJ7P-2", 1, 100)]));
    t.advertise(id("NJ7P-3"), alias("BBS"), Quality::MAX);
    assert_eq!(tells_of_our_own(&mut t, b, News::New), [(id("NJ7P-3"), 1, 1)]);
    t.withdraw(id("NJ7P-3"), alias("BBS"));
    assert!(t.forget(id("NJ7P-2")));
    assert_eq!(tells_of_our_own(&mut t, b, News::Worse), [(id("NJ7P-3"), 31, 60_000)]);
}

#[test]
fn a_neighbors_limits_keep_routes_it_would_not_take_from_it() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    t.measured(b, Peer::new(ticks(10), Some(2), Some(Duration::from_millis(1500))), PORT);
    t.heard_rif(a, &rif(vec![rip("NEAR", 1, 100), rip("FAR", 2, 100), rip("SLOW", 1, 200)]));
    // NEAR: 2 hops, 110: fine.  FAR: 3 hops: over.  SLOW: 210: over.
    assert_eq!(tells(&mut t, b, News::New), vec![(id("NEAR"), 2, 110), (id("NJ7P"), 1, 1)]);
    // FAR was kept from b, so b has not been told of it: when it
    // comes within b's limits it is told, not measured against a
    // telling that never happened (ukza-1nl.11).
    t.heard_rif(a, &rif(vec![rip("FAR", 1, 100)]));
    assert_eq!(tells(&mut t, b, News::Better), vec![(id("FAR"), 2, 110)]);
    // A negative route passes any limit.
    t.interlink_lost(a);
    // By callsign, as the table keeps them.
    assert_eq!(
        tells(&mut t, b, News::Worse),
        vec![(id("FAR"), 31, 60_000), (id("NEAR"), 31, 60_000)]
    );
}

#[test]
fn a_change_in_transport_time_moves_every_route_through_the_neighbor() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 105)]));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110), (b, 1, 115)]);
    t.transport_changed(a, ticks(30));
    assert_eq!(inp3(&t, "W1AW"), vec![(b, 1, 115), (a, 1, 130)]);
    assert_eq!(t.neighbors().next().unwrap().peer().unwrap().transport(), ticks(30));
    t.transport_changed(a, ticks(5));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 105), (b, 1, 115)]);
}

/// Routes move by what the transport time moved, not by what was
/// asked, and never to no time at all (LinBPQ's UpdateTTforRoute).
#[test]
fn routes_move_by_the_transport_change_applied_and_never_to_zero() {
    let mut t = table();
    let a = via("N0X", 1);
    interlinked(&mut t, a, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100), rip("W2AW", 1, 0)]));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
    assert_eq!(inp3(&t, "W2AW"), vec![(a, 1, 10)]);
    t.transport_changed(a, Duration::ZERO);
    assert_eq!(t.neighbors().next().unwrap().peer().unwrap().transport(), ticks(1));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 101)]);
    assert_eq!(inp3(&t, "W2AW"), vec![(a, 1, 1)]);
    interlinked(&mut t, a, peer(0));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 101)]);
    assert_eq!(inp3(&t, "W2AW"), vec![(a, 1, 1)]);
}

/// An INP3 route only as fast as the slowest of three does not
/// replace it.
#[test]
fn an_inp3_route_only_as_fast_as_the_slowest_does_not_replace_it() {
    let mut t = table();
    for (i, time) in [(0u8, 300u16), (1, 100), (2, 200), (3, 300)] {
        let from = via(&format!("N{i}X"), 1);
        interlinked(&mut t, from, peer(10));
        t.heard_rif(from, &rif(vec![rip("W1AW", 1, time)]));
    }
    assert_eq!(
        inp3(&t, "W1AW"),
        vec![(via("N1X", 1), 1, 110), (via("N2X", 1), 1, 210), (via("N0X", 1), 1, 310)]
    );
}

/// A RIP at exactly our hop and time limits is taken.
#[test]
fn a_rip_at_the_limits_is_taken() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    interlinked(&mut t, from, peer(20));
    t.heard_rif(from, &rif(vec![rip("EDGE", 4, 100), rip("LAST", 1, 8_980)]));
    assert_eq!(inp3(&t, "EDGE"), vec![(from, 4, 120)]);
    assert_eq!(inp3(&t, "LAST"), vec![(from, 1, 9_000)]);
}

#[test]
fn a_lost_interlink_takes_its_routes_away_be_they_the_best_or_not() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    t.heard_rif(b, &rif(vec![rip("W1AW", 1, 105)]));
    t.interlink_lost(b);
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
    t.interlink_lost(a);
    assert_eq!(inp3(&t, "W1AW"), vec![]);
}

/// The options learned with a node go with it when everything or
/// what is new is told; otherwise only its alias does.
#[test]
fn the_options_learned_with_a_node_go_with_it_only_when_everything_or_what_is_new_is_told() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(10));
    interlinked(&mut t, b, peer(10));
    let ip = RipOption::Ip("44.131.2.1/24".parse().unwrap());
    t.heard_rif(
        a,
        &rif(vec![Rip {
            options: vec![RipOption::Alias(alias("HIRAM")), ip.clone()],
            ..rip("W1AW", 1, 100)
        }]),
    );
    let options = |rifs: Vec<Rif>| -> Vec<(station::Id, Vec<RipOption>)> {
        rifs.into_iter().flat_map(|r| r.rips).map(|r| (r.node, r.options)).collect()
    };
    assert_eq!(
        options(rifs_to(&mut t, b, News::New, Scope::Everything, 236)),
        vec![(id("W1AW"), vec![RipOption::Alias(alias("HIRAM")), ip.clone()])]
    );
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 190)]));
    assert_eq!(names(&t, "W1AW"), ["HIRAM"]);
    assert_eq!(
        options(rifs_to(&mut t, b, News::Worse, Scope::Everything, 236)),
        vec![(id("W1AW"), vec![RipOption::Alias(alias("HIRAM"))])]
    );
    t.refresh(b);
    assert_eq!(
        options(rifs_to(&mut t, b, News::Repeated, Scope::Everything, 236)),
        vec![
            (id("NJ7P"), vec![RipOption::Alias(alias("NJ7P"))]),
            (id("W1AW"), vec![RipOption::Alias(alias("HIRAM")), ip])
        ]
    );
}

/// A route that got worse is told only when it changed at all, and,
/// unless every change is told, by three ticks and 120 percent.
#[test]
fn worse_is_told_only_past_three_ticks_and_unchanged_is_never_told() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(1));
    interlinked(&mut t, b, peer(1));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 4)]));
    assert_eq!(tells(&mut t, b, News::New), vec![(id("W1AW"), 2, 5)]);
    assert_eq!(tells(&mut t, b, News::Worse), vec![]);
    // 6 is 120 percent of 5, but only a tick worse.
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 5)]));
    assert_eq!(tells(&mut t, b, News::Worse), vec![]);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 7)]));
    assert_eq!(tells(&mut t, b, News::Worse), vec![(id("W1AW"), 2, 8)]);
}

/// A route that got better is told only by three ticks and 80
/// percent.
#[test]
fn better_is_told_only_past_three_ticks_and_eighty_percent() {
    let mut t = table();
    let a = via("N0X", 1);
    let b = via("N1X", 1);
    interlinked(&mut t, a, peer(1));
    interlinked(&mut t, b, peer(1));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 209), rip("W2AW", 1, 9)]));
    assert_eq!(tells(&mut t, b, News::New), vec![(id("W1AW"), 2, 210), (id("W2AW"), 2, 10)]);
    // W1AW: 200 is ten ticks better but over 80 percent of 210.
    // W2AW: 8 is 80 percent of 10 but only two ticks better.
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 199), rip("W2AW", 1, 7)]));
    assert_eq!(tells(&mut t, b, News::Better), vec![]);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 109), rip("W2AW", 1, 6)]));
    assert_eq!(tells(&mut t, b, News::Better), vec![(id("W1AW"), 2, 110), (id("W2AW"), 2, 7)]);
}

#[test]
fn an_interlink_made_again_moves_what_it_taught_to_the_new_transport_time() {
    let mut t = table();
    let a = via("N0X", 1);
    // Provisional, from the neighbor's request, before we measured.
    t.interlink(a, peer(1), PORT);
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 101)]);
    interlinked(&mut t, a, peer(10));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
    assert_eq!(t.neighbors().next().unwrap().peer().unwrap().transport(), ticks(10));
    // Made again the same: nothing moves.
    interlinked(&mut t, a, peer(10));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
}

#[test]
fn a_configured_neighbor_takes_inp3_routes_and_its_alias_though_locked() {
    let mut t = table();
    let a = via("N0X", 1);
    t.lock(a, q(200));
    interlinked(&mut t, a, peer(10));
    t.heard_rif(
        a,
        &rif(vec![Rip { options: vec![RipOption::Alias(alias("NODEA"))], ..rip("N0X", 1, 1) }]),
    );
    assert_eq!(inp3(&t, "N0X"), vec![(a, 1, 11)]);
    assert_eq!(names(&t, "N0X"), ["NODEA"]);
    assert!(t.find("N0X").unwrap().locked, "the NET/ROM lock stands");
    assert!(matches!(t.hop(id("N0X")), Some(Hop::Inp3(_))));
    // And is told on to another neighbor with two hops.
    let b = via("N1X", 1);
    t.measured(b, peer(10), PORT);
    assert_eq!(tells(&mut t, b, News::New), vec![(id("N0X"), 2, 11), (id("NJ7P"), 1, 1)]);
}

#[test]
fn a_node_that_does_not_do_inp3_hears_and_tells_nothing() {
    let mut t = Table::new(Params { inp3: None, ..params() });
    let a = via("N0X", 1);
    interlinked(&mut t, a, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert!(t.find("W1AW").is_none());
    assert_eq!(repeats(&mut t, a), []);
}

#[test]
fn a_nodes_broadcast_that_names_a_listed_address_leaves_no_destination_there() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let heard = nodes(vec![
        named("NJ7P-2", "OURS", "NJ7P-2", 200),
        entry("NJ7P-2", "W1AW", 100),
        entry("W1AW", "W1AW", 200),
    ]);
    t.addresses_are([id("NJ7P-2")].into());
    t.heard_nodes(from, PORT, &heard);
    assert_eq!(t.destinations().map(|d| d.id).collect::<Vec<_>>(), [id("VK2RZA"), id("W1AW")]);
    assert_eq!(t.find("OURS"), None);
}

#[test]
fn a_rif_that_names_a_listed_address_leaves_no_destination_there() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    interlinked(&mut t, from, peer(20));
    t.addresses_are([id("NJ7P-2")].into());
    t.heard_rif(from, &rif(vec![rip("NJ7P-2", 1, 100), rip("W1AW", 1, 100)]));
    assert_eq!(t.destinations().map(|d| d.id).collect::<Vec<_>>(), [id("W1AW")]);
}

#[test]
fn a_listed_address_is_local_and_told_to_no_neighbor() {
    let mut t = table();
    let to = via("VK2RZA", 1);
    interlinked(&mut t, to, peer(20));
    t.addresses_are([id("NJ7P-2"), id("NJ7P-3")].into());
    assert!(t.is_our_own(id("NJ7P-2")));
    assert!(t.is_our_own(id("NJ7P-3")));
    assert_eq!(parse_all(&t.nodes_for(1, 236)), []);
    assert_eq!(repeats(&mut t, to), [(id("NJ7P"), 1, 1)]);
}

#[test]
fn an_address_takes_routes_again_once_it_is_not_listed() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    let heard = nodes(vec![entry("NJ7P-2", "NJ7P-2", 200)]);
    t.addresses_are([id("NJ7P-2")].into());
    t.heard_nodes(from, PORT, &heard);
    assert_eq!(qualities(&t, "NJ7P-2"), []);
    t.addresses_are([].into());
    assert!(!t.is_our_own(id("NJ7P-2")));
    t.heard_nodes(from, PORT, &heard);
    assert_eq!(qualities(&t, "NJ7P-2"), [(from, 199)]);
}

#[test]
fn a_destination_already_learned_is_dropped_when_its_address_is_listed_even_in_use() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    interlinked(&mut t, from, peer(20));
    t.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P-2", "NJ7P-2", 200)]));
    t.heard_rif(from, &rif(vec![rip("NJ7P-2", 1, 100)]));
    t.set_active(&[id("NJ7P-2")].into());
    t.addresses_are([id("NJ7P-2")].into());
    assert_eq!(t.find("NJ7P-2"), None);
    assert_eq!(t.hop(id("NJ7P-2")), None);
}

#[test]
fn a_configured_neighbor_at_a_listed_address_keeps_only_what_was_configured() {
    let mut t = table();
    let (locked, from) = (via("NJ7P-2", 1), via("VK2RZA", 1));
    t.lock(locked, q(150));
    interlinked(&mut t, from, peer(20));
    t.heard_rif(from, &rif(vec![rip("NJ7P-2", 1, 100)]));
    assert_eq!(inp3(&t, "NJ7P-2"), [(from, 1, 120)]);
    t.addresses_are([id("NJ7P-2")].into());
    assert_eq!(inp3(&t, "NJ7P-2"), []);
    assert_eq!(qualities(&t, "NJ7P-2"), [(locked, 150)]);
    assert!(t.unlock(locked));
    assert_eq!(t.find("NJ7P-2"), None);
}

#[test]
fn a_frame_to_a_listed_address_is_local_and_one_from_it_makes_no_destination() {
    let mut t = table();
    t.heard_nodes(via("VK2RZA", 1), PORT, &nodes(vec![entry("NJ7P-2", "NJ7P-2", 200)]));
    t.addresses_are([id("NJ7P-2")].into());
    let to = frame("W1AW", "NJ7P-2", 7);
    assert_eq!(t.route(to.clone()), Routed::Local(to));
    t.route(frame("NJ7P-2", "NJ7P", 7));
    t.learn(id("NJ7P-2"), via("VK2RZA", 1), PORT);
    assert_eq!(t.find("NJ7P-2"), None);
}

#[test]
fn an_alias_makes_the_address_it_is_advertised_for_none_of_ours() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.advertise(id("KZ2X-3"), alias("KZCHAT"), q(200));
    assert!(!t.is_our_own(id("KZ2X-3")));
    t.heard_nodes(from, PORT, &nodes(vec![entry("KZ2X-3", "KZ2X-3", 200)]));
    assert_eq!(qualities(&t, "KZ2X-3"), [(from, 199)]);
    assert_eq!(t.route(frame("W1AW", "KZ2X-9", 7)), Routed::NoRoute);
    assert!(matches!(t.route(frame("W1AW", "KZ2X-3", 7)), Routed::Forward { .. }));
}

#[test]
fn a_neighbor_at_a_listed_address_is_no_destination_but_a_way_to_what_it_names() {
    let mut t = table();
    let from = via("NJ7P-2", 1);
    t.addresses_are([id("NJ7P-2")].into());
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    assert_eq!(t.destinations().map(|d| d.id).collect::<Vec<_>>(), [id("W1AW")]);
    assert_eq!(qualities(&t, "W1AW"), [(from, 199)]);
}

// --- theorems ---

mod theorems {
    use super::*;
    use proptest::prelude::*;

    const CALLS: [&str; 8] = ["K1A", "K2B", "K3C", "K4D", "K5E", "K6F", "K7G", "NJ7P"];

    fn any_id() -> impl Strategy<Value = station::Id> {
        prop::sample::select(CALLS.to_vec()).prop_map(id)
    }

    fn any_entry() -> impl Strategy<Value = NodesEntry> {
        (any_id(), any::<Alias>(), any_id(), any::<u8>()).prop_map(
            |(destination, alias, best_neighbor, quality)| NodesEntry {
                destination,
                alias,
                best_neighbor,
                quality: Quality::new(quality),
            },
        )
    }

    fn any_nodes() -> impl Strategy<Value = Nodes> {
        (any::<Alias>(), prop::collection::vec(any_entry(), 0..6))
            .prop_map(|(alias, entries)| Nodes { alias, entries })
    }

    fn any_via() -> impl Strategy<Value = Via<u8>> {
        (any_id(), 1u8..=3).prop_map(|(id, port)| Via { id, port })
    }

    #[derive(Debug, Clone)]
    enum Step {
        Heard(Via<u8>, bool, Nodes),
        Age,
        LinkLost(Via<u8>),
        Active(BTreeSet<station::Id>),
    }

    fn any_step() -> impl Strategy<Value = Step> {
        prop_oneof![
            6 => (any_via(), any::<bool>(), any_nodes())
                .prop_map(|(v, n, nodes)| Step::Heard(v, n, nodes)),
            1 => Just(Step::Age),
            1 => any_via().prop_map(Step::LinkLost),
            1 => prop::collection::btree_set(any_id(), 0..3).prop_map(Step::Active),
        ]
    }

    fn take(t: &mut Table<u8>, step: &Step) {
        match step {
            Step::Heard(from, normalize, nodes) => {
                t.heard_nodes(*from, Port { quality: q(200), normalize: *normalize }, nodes)
            }
            Step::Age => {
                t.age();
                t.forget_unused_neighbors(|_| false);
            }
            Step::LinkLost(via) => t.link_lost(*via),
            Step::Active(active) => t.set_active(active),
        }
    }

    fn run(steps: &[Step], max_destinations: usize, locked: Option<Via<u8>>) -> Table<u8> {
        let mut t = Table::new(Params {
            max_destinations: NonZeroUsize::new(max_destinations).expect("room for one"),
            ..params()
        });
        if let Some(via) = locked {
            t.lock(via, q(200));
        }
        for step in steps {
            take(&mut t, step);
        }
        t
    }

    #[derive(Debug, Clone)]
    enum Told {
        Step(Step),
        Rif(Via<u8>, Rif),
        Addresses(Vec<station::Id>),
        Advertised(station::Id, Alias),
        Withdrawn(station::Id, Alias),
    }

    fn any_rif() -> impl Strategy<Value = Rif> {
        let rip = (any_id(), 0u8..6, 1u16..9_500, any::<Alias>()).prop_map(
            |(node, hops, time, alias)| Rip {
                node,
                metric: Metric::new(ticks(time), hops),
                options: alias_option(alias),
            },
        );
        prop::collection::vec(rip, 0..6).prop_map(|rips| Rif { rips })
    }

    fn any_told() -> impl Strategy<Value = Told> {
        let alias = any::<Alias>;
        prop_oneof![
            6 => any_step().prop_map(Told::Step),
            3 => (any_via(), any_rif()).prop_map(|(from, rif)| Told::Rif(from, rif)),
            2 => prop::collection::vec(any_id(), 0..3).prop_map(Told::Addresses),
            1 => (any_id(), alias()).prop_map(|(id, alias)| Told::Advertised(id, alias)),
            1 => (any_id(), alias()).prop_map(|(id, alias)| Told::Withdrawn(id, alias)),
        ]
    }

    fn tell(t: &mut Table<u8>, told: Told) {
        match told {
            Told::Step(step) => take(t, &step),
            Told::Rif(from, rif) => {
                t.interlink(from, peer(10), PORT);
                t.heard_rif(from, &rif);
            }
            Told::Addresses(further) => t.addresses_are(further.into_iter().collect()),
            Told::Advertised(id, alias) => t.advertise(id, alias, q(200)),
            Told::Withdrawn(id, alias) => t.withdraw(id, alias),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn no_destination_is_an_address_of_the_stations_own(
            all in prop::collection::vec(any_told(), 0..40),
        ) {
            let mut t = table();
            for told in all {
                tell(&mut t, told);
                for call in CALLS.map(id) {
                    prop_assert!(!t.is_our_own(call) || !t.destinations.contains_key(&call));
                }
                for entry in parse_all(&t.nodes_for(1, 236)) {
                    let ours = t.applications.contains_key(&(entry.destination, entry.alias));
                    prop_assert!(ours || !t.is_our_own(entry.destination));
                }
            }
        }
    }

    fn within_limits((_, best): &(station::Id, &Inp3Route<u8>)) -> bool {
        hops_and_ticks(best.metric.a_hop_further()).0 <= 4
    }

    #[derive(Default)]
    struct Listener(BTreeMap<station::Id, (Duration, BTreeSet<Alias>)>);

    impl Listener {
        fn hears(&mut self, rif: Rif) {
            for rip in rif.rips {
                if rip.metric == Metric::Unreachable {
                    assert!(self.0.remove(&rip.node).is_some(), "told of it before");
                    continue;
                }
                let (time, names) = self.0.entry(rip.node).or_default();
                *time = rip.metric.target_time();
                names.extend(rip.alias());
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_neighbor_told_until_nothing_is_left_knows_what_the_table_has_for_it(
            all in prop::collection::vec(
                (any_told(), prop::option::of(prop::sample::select(
                    vec![News::Worse, News::New, News::Better],
                ))),
                0..40,
            ),
            paclen in 23usize..236,
        ) {
            let mut t = table();
            let to = via("W1AW", 1);
            t.measured(to, peer(10), PORT);
            let mut listener = Listener::default();
            for (told, news) in all {
                tell(&mut t, told);
                let rif = news.and_then(|news| t.next_rif(to, news, Scope::Everything, paclen));
                rif.into_iter().for_each(|rif| listener.hears(rif));
            }
            for rif in rifs_to(&mut t, to, News::Better, Scope::Everything, paclen) {
                listener.hears(rif);
            }
            let ours: BTreeSet<_> =
                t.applications.keys().map(|(address, _)| *address).chain([id("NJ7P")]).collect();
            let learned = t.destinations().filter(|d| !ours.contains(&d.id));
            let learned: BTreeMap<_, _> =
                learned.filter_map(|d| Some((d.id, d.best_inp3()?))).filter(within_limits).collect();
            let expected: BTreeSet<_> = learned.keys().copied().chain(ours).collect();
            prop_assert_eq!(listener.0.keys().copied().collect::<BTreeSet<_>>(), expected);
            for (node, route) in learned {
                let (told, names) = &listener.0[&node];
                let time = route.metric.target_time();
                prop_assert!(time.abs_diff(*told) < LEAST_CHANGE_TOLD
                    || (time * 100 < *told * 120 && time * 100 > *told * 80));
                prop_assert!(t.destinations[&node].aliases().all(|name| names.contains(&name)));
            }
        }
    }

    proptest! {
        #[test]
        fn at_most_three_routes_best_first_never_to_self_and_within_bounds(
            steps in prop::collection::vec(any_step(), 0..40),
            max_destinations in 1usize..6,
        ) {
            let t = run(&steps, max_destinations, None);
            prop_assert!(t.destinations().count() <= max_destinations);
            for d in t.destinations() {
                prop_assert_ne!(d.id, id("NJ7P"));
                prop_assert!(d.routes().len() <= ROUTES_PER_DESTINATION);
                prop_assert!(d.routes().windows(2).all(|w| w[0].quality >= w[1].quality));
                for r in d.routes() {
                    prop_assert!(t.neighbors.contains_key(&r.via));
                    prop_assert_ne!(r.via.id, id("NJ7P"));
                }
                let vias: std::collections::BTreeSet<_> = d.routes().iter().map(|r| r.via).collect();
                prop_assert_eq!(vias.len(), d.routes().len(), "one route per neighbor");
                let aliases: std::collections::BTreeSet<_> = d.aliases().collect();
                prop_assert_eq!(aliases.len(), d.aliases().count(), "each alias once");
                prop_assert!(aliases.len() <= ALIASES_PER_DESTINATION);
                prop_assert!(!aliases.contains(&Alias::BLANK));
            }
            // A derated route may fall below the minimum quality; it
            // is kept, and not advertised.
            for f in t.nodes_for(1, 236) {
                for e in Nodes::parse(&f).unwrap().entries {
                    prop_assert_ne!(e.destination, id("NJ7P"));
                    let best = t.best(e.destination).unwrap();
                    prop_assert!(best.quality.get() >= 10);
                    prop_assert!(e.quality.unwrap() <= best.quality);
                    prop_assert_eq!(e.best_neighbor, best.via.id);
                }
            }
        }

        #[test]
        fn a_locked_destination_and_its_route_survive_everything(
            steps in prop::collection::vec(any_step(), 0..40),
            max_destinations in 1usize..4,
        ) {
            let locked = via("K1A", 1);
            let t = run(&steps, max_destinations, Some(locked));
            let d = t.find("K1A").expect("locked destination");
            prop_assert!(d.locked);
            let r = d.routes().iter().find(|r| r.via == locked).expect("locked route");
            prop_assert_eq!(r.quality, q(200));
            prop_assert_eq!(r.obsolescence, Obsolescence::Locked);
            prop_assert_eq!(t.neighbors[&locked].quality, q(200));
        }

        #[test]
        fn an_active_destination_survives_everything(
            steps in prop::collection::vec(any_step(), 0..40),
            max_destinations in 1usize..4,
        ) {
            let mut steps = steps;
            for step in &mut steps {
                if let Step::Active(active) = step {
                    active.insert(id("K2B"));
                }
            }
            let mut t = run(&[], max_destinations, None);
            t.heard_nodes(via("K2B", 1), Port { quality: q(200), normalize: false }, &nodes(vec![]));
            t.set_active(&[id("K2B")].into());
            for step in &steps {
                take(&mut t, step);
            }
            prop_assert!(t.find("K2B").is_some());
        }
    }
}

/// The shape a neighbor's broadcast has: a node it reaches
/// somewhere we cannot, beside its entry for us.
#[test]
fn a_node_behind_a_neighbor_is_learned_from_its_broadcast() {
    let mut t = table();
    let from = via("W1MV", 1);
    let port = port_at(200);
    t.heard_nodes(from, port, &nodes(vec![entry("KA5D", "KA5D", 144), entry("NJ7P", "NJ7P", 192)]));
    assert_eq!(
        qualities(&t, "KA5D"),
        vec![(from, 113)],
        "the far node is reachable through the neighbor that named it"
    );
    assert_eq!(
        t.hop(id("KA5D")).map(|h| h.via()),
        Some(from),
        "and the way to it is the way a circuit takes"
    );
}

#[test]
fn an_inp3_route_worth_less_than_the_minimum_quality_is_not_advertised() {
    let mut t = table();
    let a = via("N0X", 1);
    interlinked(&mut t, a, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 3, 4_990)]));
    assert_eq!(inp3(&t, "W1AW"), vec![(a, 3, 5_000)]);
    assert!(parse_all(&t.nodes_for(2, 236)).iter().all(|e| e.destination != id("W1AW")));
}

#[test]
fn a_transport_change_for_a_neighbor_with_no_inp3_moves_nothing() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
    t.transport_changed(from, ticks(20));
    assert_eq!(t.neighbors().next().unwrap().inp3, None);
    assert_eq!(qualities(&t, "W1AW"), vec![(from, 199)]);
}

#[test]
fn a_rip_for_a_full_table_is_not_taken() {
    let mut t = Table::new(Params { max_destinations: NonZeroUsize::new(1).unwrap(), ..params() });
    t.lock(via("VK2RZA", 1), q(200));
    let a = via("N0X", 1);
    interlinked(&mut t, a, peer(10));
    t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
    assert!(t.find("W1AW").is_none());
    assert_eq!(t.destinations().count(), 1);
}

#[test]
fn an_unlocked_route_goes_and_its_neighbor_ages_like_any_other() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.lock(from, q(220));
    assert!(t.unlock(from));
    assert!(!t.unlock(from), "unlocked already");
    assert_eq!(t.find("VK2RZA"), None);
    let n = t.neighbors().next().unwrap();
    assert!(!n.locked);
    t.link_lost(from);
    assert_eq!(t.neighbors().next().unwrap().quality, q(220).derated());
}

#[test]
fn a_station_configured_on_two_ports_stays_locked_when_one_of_its_routes_is_unlocked() {
    let mut t = table();
    let (one, two) = (via("VK2RZA", 1), via("VK2RZA", 2));
    t.lock(one, q(200));
    t.lock(two, q(50));
    assert!(t.unlock(one));
    t.heard_nodes(via("N0X", 1), PORT, &nodes(vec![entry("VK2RZA", "K1A", 200)]));
    assert_eq!(qualities(&t, "VK2RZA"), [(two, 50)]);
    assert!(!t.forget(id("VK2RZA")));
    assert!(t.unlock(two));
    assert_eq!(t.find("VK2RZA"), None);
}

#[test]
fn a_learned_destination_forgotten_goes_and_a_locked_one_stays() {
    let mut t = table();
    let from = via("VK2RZA", 1);
    t.heard_nodes(from, port_at(200), &nodes(vec![entry("W1AW", "W1AW", 150)]));
    assert!(t.find("W1AW").is_some());
    assert!(t.forget(id("W1AW")));
    assert_eq!(t.find("W1AW"), None);
    assert!(!t.forget(id("W1AW")));
    t.lock(via("N0X", 1), q(50));
    assert!(!t.forget(id("N0X")));
    assert!(t.find("N0X").is_some());
}
