// SPDX-License-Identifier: ISC

use urf::station::testing::{id, who};

use super::*;

const ALL: Permits = Permits { new_routes: true, lower_costs: true };
const BAD_NEWS_ONLY: Permits = Permits { new_routes: false, lower_costs: false };

fn a() -> station::Id {
    id("DB0AAA")
}

fn b() -> station::Id {
    id("DB0BBB")
}

fn c() -> station::Id {
    id("DB0CCC")
}

fn x() -> station::Id {
    id("DB0XXX")
}

fn ticks(cost: u32) -> NonZeroU32 {
    NonZeroU32::new(cost).expect("a cost is at least 1")
}

fn cost(ticks_sent: u32) -> Announcement {
    Announcement::Cost(ticks(ticks_sent))
}

fn ssids(lowest: Ssid, highest: Ssid) -> SsidRange {
    SsidRange::new(lowest, highest).expect("the lowest first")
}

fn entry(lowest: station::Id, highest: Ssid, announcement: Announcement) -> Entry {
    Entry { callsign: lowest.callsign(), ssids: ssids(lowest.ssid(), highest), announcement }
}

fn table_made_at(now: Ticks) -> Table {
    Table::new(who("KZ2X"), ssids(Ssid::S0, Ssid::S3), [a(), b(), c()], now)
}

fn empty_table() -> Table {
    table_made_at(Ticks(0))
}

fn join(table: &mut Table, neighbor: station::Id, link_cost: u32) {
    table.hello(neighbor, ssids(Ssid::S0, Ssid::S5));
    table.link_cost(neighbor, ticks(link_cost));
}

fn joined_table() -> Table {
    let mut table = empty_table();
    join(&mut table, a(), 10);
    join(&mut table, b(), 20);
    join(&mut table, c(), 30);
    table
}

fn announce(table: &mut Table, neighbor: station::Id, announcement: Announcement) {
    table.announced(neighbor, &[entry(x(), Ssid::S15, announcement)]);
}

fn owed_for(
    table: &Table,
    neighbor: station::Id,
    lowest: station::Id,
    permits: Permits,
) -> Option<Announcement> {
    table
        .owed(neighbor, permits)
        .into_iter()
        .find(|entry| entry.callsign == lowest.callsign() && entry.ssids.lowest() == lowest.ssid())
        .map(|entry| entry.announcement)
}

fn owed_to_b(table: &Table) -> Option<Announcement> {
    owed_for(table, b(), x(), ALL)
}

fn send_all_to_b(table: &mut Table) {
    let owed = table.owed(b(), ALL);
    table.sent(b(), &owed);
}

fn table_that_told_b_of_x_at_100() -> Table {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    assert_eq!(owed_to_b(&table), Some(cost(136)));
    send_all_to_b(&mut table);
    table
}

fn via_and_cost(table: &Table, address: station::Id) -> Option<(station::Id, u32)> {
    table.resolve(address).map(|route| (route.via, route.cost.get()))
}

fn held_down(table: &Table) -> bool {
    let destination = table.destinations().find(|destination| destination.lowest == x());
    destination.expect("a route to DB0XXX").held_down
}

#[track_caller]
fn assert_held_for(mut table: Table, length: u32) {
    table.tick(Ticks(length - 1));
    assert!(held_down(&table));
    table.tick(Ticks(length));
    assert!(!held_down(&table));
}

#[test]
fn the_neighbor_with_the_lowest_cost_is_used() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    announce(&mut table, b(), cost(99));
    assert_eq!(
        table.resolve(x()),
        Some(Route { ssids: ssids(Ssid::S0, Ssid::S15), cost: ticks(99), via: b() })
    );
}

#[test]
fn the_neighbor_configured_first_is_used_among_equals() {
    let mut table = joined_table();
    announce(&mut table, c(), cost(100));
    announce(&mut table, b(), cost(100));
    assert_eq!(via_and_cost(&table, x()), Some((b(), 100)));
    announce(&mut table, a(), cost(100));
    assert_eq!(via_and_cost(&table, x()), Some((a(), 100)));
}

#[test]
fn an_address_is_found_by_its_own_entry_and_then_by_the_cheapest_range() {
    let mut table = joined_table();
    table.announced(
        a(),
        &[entry(id("DB0XXX"), Ssid::S15, cost(50)), entry(id("DB0XXX-5"), Ssid::S5, cost(500))],
    );
    table.announced(b(), &[entry(id("DB0XXX-2"), Ssid::S9, cost(40))]);

    assert_eq!(via_and_cost(&table, id("DB0XXX")), Some((a(), 50)));
    assert_eq!(via_and_cost(&table, id("DB0XXX-1")), Some((a(), 50)));
    assert_eq!(via_and_cost(&table, id("DB0XXX-2")), Some((b(), 40)));
    assert_eq!(via_and_cost(&table, id("DB0XXX-5")), Some((a(), 500)));
    assert_eq!(via_and_cost(&table, id("DB0XXX-9")), Some((b(), 40)));
    assert_eq!(via_and_cost(&table, id("DB0XXX-10")), Some((a(), 50)));
    assert_eq!(via_and_cost(&table, id("DB0XXY")), None);
}

#[test]
fn a_neighbors_range_is_the_one_of_its_hello_whatever_else_it_announces() {
    let mut table = joined_table();
    table.announced(
        a(),
        &[entry(id("DB0AAA-4"), Ssid::S4, cost(5)), entry(x(), Ssid::S5, cost(50))],
    );
    let up_to_5 = Addresses { callsign: who("DB0AAA"), ssids: ssids(Ssid::S0, Ssid::S5) };
    assert_eq!(table.range_of(a()), Some(up_to_5));
    assert_eq!(table.range_of(x()), None, "no neighbor");
    table.forget(a());
    assert_eq!(table.range_of(a()), None);
}

#[test]
fn a_neighbor_is_a_destination_at_the_cost_of_its_link() {
    let mut table = empty_table();
    table.hello(a(), ssids(Ssid::S0, Ssid::S5));
    assert_eq!(table.resolve(a()), None);

    table.link_cost(a(), ticks(10));
    let route = Route { ssids: ssids(Ssid::S0, Ssid::S5), cost: ticks(10), via: a() };
    assert_eq!(table.resolve(a()), Some(route));
    assert_eq!(table.resolve(id("DB0AAA-5")), Some(route));
    assert_eq!(table.resolve(id("DB0AAA-6")), None);

    table.link_cost(a(), ticks(12));
    assert_eq!(via_and_cost(&table, a()), Some((a(), 12)));
}

#[test]
fn a_neighbor_is_reached_through_another_when_that_is_cheaper() {
    let mut table = joined_table();
    table.announced(a(), &[entry(c(), Ssid::S5, cost(25))]);
    assert_eq!(via_and_cost(&table, c()), Some((a(), 25)));
}

#[test]
fn a_neighbors_entry_for_itself_does_not_change_the_cost_of_its_link() {
    let mut table = joined_table();
    table.announced(a(), &[entry(a(), Ssid::S5, cost(1))]);
    assert_eq!(via_and_cost(&table, a()), Some((a(), 10)));
    table.announced(a(), &[entry(a(), Ssid::S5, Announcement::Withdrawal)]);
    assert_eq!(via_and_cost(&table, a()), Some((a(), 10)));
}

#[test]
fn an_entry_for_the_nodes_own_lowest_address_is_ignored() {
    let mut table = joined_table();
    table.announced(a(), &[entry(id("KZ2X"), Ssid::S15, cost(50))]);
    assert_eq!(table.resolve(id("KZ2X")), None);
}

#[test]
fn a_destination_in_the_nodes_own_range_is_never_announced() {
    let mut table = joined_table();
    table.announced(
        a(),
        &[entry(id("KZ2X-3"), Ssid::S3, cost(50)), entry(id("KZ2X-4"), Ssid::S4, cost(50))],
    );
    assert_eq!(owed_for(&table, b(), id("KZ2X-3"), ALL), None);
    assert_eq!(owed_for(&table, b(), id("KZ2X-4"), ALL), Some(cost(79)));
}

#[test]
fn what_is_owed_is_in_the_order_of_the_addresses() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    assert_eq!(
        table.owed(b(), ALL),
        [
            entry(a(), Ssid::S5, cost(34)),
            entry(c(), Ssid::S5, cost(57)),
            entry(x(), Ssid::S15, cost(136)),
        ]
    );
    send_all_to_b(&mut table);
    assert_eq!(table.owed(b(), ALL), []);
}

#[test]
fn nothing_is_owed_to_a_neighbor_that_has_not_said_hello() {
    let mut table = empty_table();
    join(&mut table, a(), 10);
    assert_eq!(table.owed(b(), ALL), []);
    assert_eq!(table.owed_ceiling(b()), None);
}

#[test]
fn nothing_is_announced_to_the_neighbor_the_route_goes_through() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    assert_eq!(owed_for(&table, a(), x(), ALL), None);
}

#[test]
fn a_sum_at_the_neighbors_ceiling_is_announced_and_one_over_it_is_not() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    table.ceiling(b(), Ceiling { highest_cost: 121, resend: false });
    assert_eq!(owed_to_b(&table), Some(cost(136)));
    table.ceiling(b(), Ceiling { highest_cost: 120, resend: false });
    assert_eq!(owed_to_b(&table), None);
}

#[test]
fn a_neighbors_ceiling_is_3000_until_it_says_otherwise() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(2979));
    assert_eq!(owed_to_b(&table), Some(cost(3375)));
    announce(&mut table, a(), cost(2980));
    table.tick(Ticks(1800));
    assert_eq!(owed_to_b(&table), None);
}

#[test]
fn a_lower_ceiling_withdraws_what_is_now_over_it() {
    let mut table = table_that_told_b_of_x_at_100();
    table.ceiling(b(), Ceiling { highest_cost: 120, resend: false });
    assert_eq!(table.owed(b(), BAD_NEWS_ONLY), [entry(x(), Ssid::S15, Announcement::Withdrawal)]);
}

#[test]
fn a_new_route_waits_for_the_cost_of_the_link() {
    let mut table = empty_table();
    join(&mut table, a(), 10);
    table.hello(b(), ssids(Ssid::S0, Ssid::S5));
    announce(&mut table, a(), cost(100));
    assert_eq!(table.owed(b(), ALL), []);
    table.link_cost(b(), ticks(20));
    assert_eq!(owed_to_b(&table), Some(cost(136)));
}

#[test]
fn a_new_route_waits_while_the_neighbor_has_asked_for_a_pause() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    table.pause(b());
    assert_eq!(table.owed(b(), ALL), []);
    table.resume(b());
    assert_eq!(owed_to_b(&table), Some(cost(136)));
}

#[test]
fn a_new_route_waits_for_its_permit_and_for_no_other() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    let lower_costs = Permits { new_routes: false, lower_costs: true };
    assert_eq!(owed_for(&table, b(), x(), lower_costs), None);
    let new_routes = Permits { new_routes: true, lower_costs: false };
    assert_eq!(owed_for(&table, b(), x(), new_routes), Some(cost(136)));
}

#[test]
fn a_new_route_waits_for_the_hold_down_to_end() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    announce(&mut table, a(), Announcement::Withdrawal);
    announce(&mut table, a(), cost(100));
    table.tick(Ticks(1799));
    assert_eq!(owed_to_b(&table), None);
    table.tick(Ticks(1800));
    assert_eq!(owed_to_b(&table), Some(cost(136)));
}

#[test]
fn a_new_route_is_sent_only_when_it_is_a_quarter_better_than_the_neighbors() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    announce(&mut table, b(), cost(151));
    assert_eq!(owed_to_b(&table), None);
    announce(&mut table, b(), cost(152));
    assert_eq!(owed_to_b(&table), Some(cost(136)));
}

#[test]
fn a_lower_cost_is_sent_only_when_it_is_a_quarter_better_than_the_last_sent() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, a(), cost(88));
    assert_eq!(owed_to_b(&table), None);
    announce(&mut table, a(), cost(87));
    assert_eq!(owed_to_b(&table), Some(cost(121)));
}

#[test]
fn a_lower_cost_is_compared_with_what_the_neighbor_announces_if_it_announces() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, a(), cost(87));
    announce(&mut table, b(), cost(135));
    assert_eq!(owed_to_b(&table), None);
    announce(&mut table, b(), cost(136));
    assert_eq!(owed_to_b(&table), Some(cost(121)));

    announce(&mut table, b(), cost(1000));
    announce(&mut table, a(), cost(99));
    table.tick(Ticks(1800));
    assert_eq!(owed_to_b(&table), Some(cost(135)));
}

#[test]
fn a_cost_that_has_not_changed_is_not_sent_again() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, b(), cost(1000));
    announce(&mut table, a(), cost(100));
    assert_eq!(owed_to_b(&table), None);
}

#[test]
fn a_lower_cost_waits_for_its_permit_and_for_no_other() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, a(), cost(87));
    let new_routes = Permits { new_routes: true, lower_costs: false };
    assert_eq!(owed_for(&table, b(), x(), new_routes), None);
    table.pause(b());
    let lower_costs = Permits { new_routes: false, lower_costs: true };
    assert_eq!(owed_for(&table, b(), x(), lower_costs), Some(cost(121)));
}

#[test]
fn a_lower_cost_waits_for_the_hold_down_to_end() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, a(), cost(130));
    assert_eq!(owed_to_b(&table), Some(cost(169)));
    send_all_to_b(&mut table);
    announce(&mut table, a(), cost(50));
    table.tick(Ticks(859));
    assert_eq!(owed_to_b(&table), None);
    table.tick(Ticks(860));
    assert_eq!(owed_to_b(&table), Some(cost(79)));
}

#[test]
fn a_sum_that_has_risen_above_the_figure_last_sent_is_sent_at_once() {
    let mut table = table_that_told_b_of_x_at_100();
    table.pause(b());
    announce(&mut table, a(), cost(115));
    assert_eq!(owed_for(&table, b(), x(), BAD_NEWS_ONLY), None);
    announce(&mut table, a(), cost(116));
    assert!(held_down(&table));
    assert_eq!(owed_for(&table, b(), x(), BAD_NEWS_ONLY), Some(cost(154)));
}

#[test]
fn a_dearer_link_to_the_neighbor_raises_the_sum_and_holds_nothing_else_down() {
    let mut table = table_that_told_b_of_x_at_100();
    table.link_cost(b(), ticks(36));
    assert_eq!(owed_for(&table, b(), x(), BAD_NEWS_ONLY), Some(cost(154)));
    assert!(!held_down(&table));
}

#[test]
fn a_change_of_the_range_is_sent_at_once() {
    let mut table = table_that_told_b_of_x_at_100();
    table.announced(a(), &[entry(x(), Ssid::S9, cost(100))]);
    assert_eq!(table.owed(b(), BAD_NEWS_ONLY), [entry(x(), Ssid::S9, cost(136))]);
}

#[test]
fn a_destination_that_can_no_longer_be_announced_is_withdrawn_once() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, a(), Announcement::Withdrawal);
    let withdrawn = [entry(x(), Ssid::S15, Announcement::Withdrawal)];
    assert_eq!(table.owed(b(), BAD_NEWS_ONLY), withdrawn);
    table.sent(b(), &withdrawn);
    assert_eq!(table.owed(b(), ALL), []);
}

#[test]
fn a_route_that_moves_to_a_neighbor_is_withdrawn_from_it_and_announced_to_the_other() {
    let mut table = table_that_told_b_of_x_at_100();
    announce(&mut table, b(), cost(50));
    assert_eq!(owed_to_b(&table), Some(Announcement::Withdrawal));
    assert_eq!(owed_for(&table, a(), x(), ALL), Some(cost(68)));
}

#[test]
fn a_rise_holds_for_600_ticks_and_twice_the_new_cost() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), cost(20));
    assert_held_for(table, 640);
}

#[test]
fn a_rise_to_600_holds_for_1800_ticks() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), cost(600));
    assert_held_for(table, 1800);
}

#[test]
fn a_rise_to_601_holds_for_1800_ticks() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), cost(601));
    assert_held_for(table, 1800);
}

#[test]
fn a_rise_to_the_highest_cost_a_link_can_have_holds_for_1800_ticks() {
    let mut table = joined_table();
    table.link_cost(a(), NonZeroU32::MAX);
    table.tick(Ticks(1799));
    assert!(table.destinations().any(|known| known.lowest == a() && known.held_down));
    table.tick(Ticks(1800));
    assert!(table.destinations().all(|known| !known.held_down));
}

#[test]
fn a_loss_holds_for_1800_ticks() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), Announcement::Withdrawal);
    announce(&mut table, a(), cost(10));
    assert_held_for(table, 1800);
}

#[test]
fn a_shorter_hold_does_not_end_a_longer_one() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), Announcement::Withdrawal);
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), cost(20));
    assert_held_for(table, 1800);
}

#[test]
fn a_hold_begun_before_the_first_tick_is_counted_from_when_the_table_was_made() {
    let mut table = table_made_at(Ticks(50_000));
    join(&mut table, a(), 10);
    announce(&mut table, a(), cost(10));
    announce(&mut table, a(), cost(20));
    table.tick(Ticks(50_639));
    assert!(held_down(&table));
    table.tick(Ticks(50_640));
    assert!(!held_down(&table));
}

#[test]
fn a_new_route_and_a_lower_cost_hold_nothing_down() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(20));
    assert!(!held_down(&table));
    announce(&mut table, a(), cost(10));
    assert!(!held_down(&table));
}

#[test]
fn a_change_to_a_dearer_neighbor_holds_down() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    announce(&mut table, b(), cost(200));
    assert!(!held_down(&table));
    announce(&mut table, a(), Announcement::Withdrawal);
    assert_eq!(via_and_cost(&table, x()), Some((b(), 200)));
    assert_held_for(table, 1000);
}

#[test]
fn an_announced_cost_over_the_ceiling_is_a_withdrawal() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(3000));
    assert_eq!(via_and_cost(&table, x()), Some((a(), 3000)));
    announce(&mut table, a(), cost(3001));
    assert_eq!(table.resolve(x()), None);
}

#[test]
fn an_announced_cost_over_10000_is_a_withdrawal() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    announce(&mut table, a(), cost(10_001));
    assert_eq!(table.resolve(x()), None);
}

#[test]
fn a_hello_forgets_what_was_learned_from_the_neighbor() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    table.hello(a(), ssids(Ssid::S0, Ssid::S7));
    assert_eq!(table.resolve(x()), None);
    assert_eq!(table.resolve(a()), None);
    table.link_cost(a(), ticks(10));
    assert_eq!(via_and_cost(&table, id("DB0AAA-7")), Some((a(), 10)));
}

#[test]
fn a_hello_forgets_what_was_announced_to_the_neighbor() {
    let mut table = table_that_told_b_of_x_at_100();
    table.ceiling(b(), Ceiling { highest_cost: 5, resend: false });
    table.pause(b());
    table.hello(b(), ssids(Ssid::S0, Ssid::S5));
    assert_eq!(table.owed(b(), ALL), []);
    table.link_cost(b(), ticks(20));
    assert_eq!(owed_to_b(&table), Some(cost(136)));
}

#[test]
fn a_failed_link_removes_every_route_through_the_neighbor() {
    let mut table = joined_table();
    table.announced(
        a(),
        &[entry(x(), Ssid::S15, cost(100)), entry(id("DB0YYY"), Ssid::S0, cost(100))],
    );
    announce(&mut table, b(), cost(200));
    table.forget(a());

    let left: Vec<_> = table
        .destinations()
        .map(|destination| (destination.lowest, destination.route.via, destination.held_down))
        .collect();
    assert_eq!(left, [(b(), b(), false), (c(), c(), false), (x(), b(), true)]);
    assert_eq!(table.owed(a(), ALL), []);
}

fn a_new_neighbor() -> station::Id {
    id("DB0NEW")
}

fn table_with_a_neighbor_added() -> Table {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    table.add_neighbor(a_new_neighbor());
    table
}

#[test]
fn a_neighbor_added_later_is_owed_nothing_until_its_hello_and_then_what_every_neighbor_is() {
    let mut table = table_with_a_neighbor_added();
    assert_eq!(table.owed(a_new_neighbor(), ALL), []);
    assert_eq!(table.range_of(a_new_neighbor()), None);
    join(&mut table, a_new_neighbor(), 20);
    assert_eq!(owed_for(&table, a_new_neighbor(), x(), ALL), Some(cost(136)));
    assert_eq!(owed_to_b(&table), Some(cost(136)));
}

#[test]
fn a_neighbor_added_later_is_learned_from() {
    let mut table = table_with_a_neighbor_added();
    join(&mut table, a_new_neighbor(), 20);
    announce(&mut table, a_new_neighbor(), cost(50));
    assert_eq!(via_and_cost(&table, x()), Some((a_new_neighbor(), 50)));
    assert_eq!(via_and_cost(&table, a_new_neighbor()), Some((a_new_neighbor(), 20)));
}

#[test]
fn a_neighbor_that_is_removed_takes_its_routes_and_what_it_was_owed_with_it() {
    let mut table = table_with_a_neighbor_added();
    join(&mut table, a_new_neighbor(), 20);
    announce(&mut table, a_new_neighbor(), cost(50));
    table.remove_neighbor(a_new_neighbor());
    assert_eq!(via_and_cost(&table, x()), Some((a(), 100)));
    assert_eq!(via_and_cost(&table, a_new_neighbor()), None);
    assert_eq!(table.owed(a_new_neighbor(), ALL), []);

    announce(&mut table, a_new_neighbor(), cost(50));
    join(&mut table, a_new_neighbor(), 20);
    assert_eq!(via_and_cost(&table, x()), Some((a(), 100)));
    assert_eq!(table.range_of(a_new_neighbor()), None);
}

#[test]
fn a_neighbor_that_asks_again_is_sent_what_it_was_sent_before_and_nothing_else() {
    let mut table = joined_table();
    announce(&mut table, a(), cost(100));
    table.sent(b(), &[entry(x(), Ssid::S15, cost(136))]);
    table.ceiling(b(), Ceiling { highest_cost: 3000, resend: true });
    let again = [entry(x(), Ssid::S15, cost(136))];
    assert_eq!(table.owed(b(), BAD_NEWS_ONLY), again);
    table.sent(b(), &again);
    assert_eq!(table.owed(b(), BAD_NEWS_ONLY), []);
}

fn numbered(number: usize) -> station::Id {
    id(&format!("DL{number:04}"))
}

fn numbered_entries(count: usize, announcement: Announcement) -> Vec<Entry> {
    (0..count).map(|number| entry(numbered(number), Ssid::S0, announcement)).collect()
}

fn table_holding(destinations: usize, each_cost: u32) -> Table {
    let mut table = empty_table();
    join(&mut table, a(), 10);
    table.hello(b(), ssids(Ssid::S0, Ssid::S5));
    table.announced(a(), &numbered_entries(destinations - 1, cost(each_cost)));
    assert_eq!(table.destinations().count(), destinations);
    table
}

fn send_ceiling_to_b(table: &mut Table) {
    let ceiling = table.owed_ceiling(b()).expect("a ceiling to send");
    table.ceiling_sent(b(), ceiling);
    assert_eq!(table.owed_ceiling(b()), None);
}

fn owed_at(table: &mut Table, now: u32) -> Option<Ceiling> {
    table.tick(Ticks(now));
    table.owed_ceiling(b())
}

#[test]
fn a_table_of_1990_keeps_its_ceiling() {
    let mut table = table_holding(1990, 800);
    assert_eq!(owed_at(&mut table, 1200), None);
}

#[test]
fn a_table_of_1991_lowers_its_ceiling_an_eighth_under_its_dearest_route_after_1200_ticks() {
    let mut table = table_holding(1991, 800);
    assert_eq!(owed_at(&mut table, 1199), None);
    let lowered = Some(Ceiling { highest_cost: 700, resend: false });
    assert_eq!(owed_at(&mut table, 1200), lowered);
    assert_eq!(table.owed_ceiling(a()), lowered);
}

#[test]
fn the_first_change_of_a_ceiling_is_1200_ticks_after_the_table_was_made() {
    let mut table = table_made_at(Ticks(50_000));
    table.hello(b(), ssids(Ssid::S0, Ssid::S5));
    table.announced(b(), &numbered_entries(1991, cost(800)));
    assert_eq!(owed_at(&mut table, 51_199), None);
    let lowered = Some(Ceiling { highest_cost: 700, resend: false });
    assert_eq!(owed_at(&mut table, 51_200), lowered);
}

#[test]
fn a_ceiling_under_the_dearest_route_is_lowered_by_an_eighth_of_itself() {
    let mut table = table_holding(1991, 3000);
    table.link_cost(a(), ticks(5000));
    let once = Some(Ceiling { highest_cost: 2625, resend: false });
    assert_eq!(owed_at(&mut table, 1200), once);
    assert_eq!(owed_at(&mut table, 2399), once);
    let twice = Some(Ceiling { highest_cost: 2297, resend: false });
    assert_eq!(owed_at(&mut table, 2400), twice);
}

#[test]
fn a_ceiling_is_not_lowered_under_16() {
    let mut table = table_holding(1991, 10);
    let lowest = Some(Ceiling { highest_cost: 16, resend: false });
    assert_eq!(owed_at(&mut table, 1200), lowest);
}

#[test]
fn a_ceiling_rises_by_a_sixteenth_and_1_to_3000_once_fewer_than_1950_are_held() {
    let mut table = table_holding(1991, 3000);
    table.tick(Ticks(1200));
    send_ceiling_to_b(&mut table);

    table.announced(a(), &numbered_entries(41, Announcement::Withdrawal));
    assert_eq!(table.destinations().count(), 1950);
    assert_eq!(owed_at(&mut table, 2400), None);

    table.announced(a(), &numbered_entries(42, Announcement::Withdrawal));
    assert_eq!(table.destinations().count(), 1949);
    let raised = |highest_cost| Some(Ceiling { highest_cost, resend: false });
    assert_eq!(owed_at(&mut table, 3600), raised(2790));
    assert_eq!(owed_at(&mut table, 4800), raised(2965));
    assert_eq!(owed_at(&mut table, 6000), raised(3000));
    send_ceiling_to_b(&mut table);
    assert_eq!(owed_at(&mut table, 7200), None);
}

#[test]
fn a_ceiling_under_3000_is_owed_after_a_hello_and_holds_for_what_is_learned() {
    let mut table = table_holding(1991, 3000);
    table.tick(Ticks(1200));
    send_ceiling_to_b(&mut table);
    table.hello(b(), ssids(Ssid::S0, Ssid::S5));
    assert_eq!(table.owed_ceiling(b()), Some(Ceiling { highest_cost: 2625, resend: false }));

    announce(&mut table, b(), cost(2625));
    assert_eq!(via_and_cost(&table, x()), Some((b(), 2625)));
    announce(&mut table, b(), cost(2626));
    assert_eq!(table.resolve(x()), None);
}

#[test]
fn a_destination_past_2000_is_refused_and_asked_for_again_after_300_ticks() {
    let mut table = table_holding(2000, 800);
    announce(&mut table, b(), cost(100));
    assert_eq!(table.resolve(x()), None);
    assert_eq!(owed_at(&mut table, 200), None);
    announce(&mut table, b(), cost(100));
    assert_eq!(owed_at(&mut table, 299), None);
    let lowered = Some(Ceiling { highest_cost: 700, resend: true });
    assert_eq!(owed_at(&mut table, 300), lowered);
    assert_eq!(table.owed_ceiling(a()), lowered);
    send_ceiling_to_b(&mut table);
}

#[test]
fn a_refused_destination_is_asked_for_again_even_if_the_ceiling_cannot_change() {
    let mut table = table_holding(2000, 10);
    let asked = Some(Ceiling { highest_cost: 16, resend: true });
    announce(&mut table, b(), cost(10));
    assert_eq!(owed_at(&mut table, 300), asked);
    send_ceiling_to_b(&mut table);
    announce(&mut table, b(), cost(10));
    assert_eq!(owed_at(&mut table, 600), asked);
}

#[test]
fn a_full_table_takes_news_of_the_destinations_it_holds_and_every_neighbor() {
    let mut table = table_holding(2000, 800);
    table.announced(b(), &[entry(numbered(0), Ssid::S0, cost(700))]);
    assert_eq!(via_and_cost(&table, numbered(0)), Some((b(), 700)));
    join(&mut table, c(), 30);
    assert_eq!(via_and_cost(&table, c()), Some((c(), 30)));
    assert_eq!(owed_at(&mut table, 300), None);
}
