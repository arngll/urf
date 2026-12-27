// SPDX-License-Identifier: ISC

use urf::rose::testing::rose_address;

use super::*;

const CALLER_IS: usize = 0;
const NEIGHBORS: [&str; 5] = ["N0L", "N0R", "N0M", "N0P", "N0Q"];

type Entry = (Address, u32, usize);

fn entries() -> impl Strategy<Value = Vec<Entry>> {
    let near = prop_oneof![3 => Just(address(THERE)), 1 => rose_address()];
    prop::collection::vec((near, 0u32..=10, 0..NEIGHBORS.len()), 0..12)
}

fn asked_by_scan(entries: &[Entry], out_of_order: &[bool]) -> (Vec<usize>, bool) {
    let there = address(THERE);
    let mut asked = Vec::new();
    let mut passed_over = false;
    for length in (0..=10).rev() {
        for (prefix, digits, neighbor) in entries {
            let counted = usize::try_from(*digits).unwrap();
            let matches = prefix.digits()[..counted] == there.digits()[..counted];
            if *digits != length || !matches || *neighbor == CALLER_IS {
                continue;
            }
            if out_of_order[*neighbor] {
                passed_over = true;
            } else if !asked.contains(neighbor) {
                asked.push(*neighbor);
            }
        }
    }
    (asked, passed_over)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_call_is_asked_of_each_neighbor_on_its_routes_in_order_but_those_out_of_order(
        entries in entries(),
        out_of_order in prop::collection::vec(any::<bool>(), NEIGHBORS.len()),
    ) {
        let (mut rose, _switch) = rose_at(HERE);
        let neighbors = NEIGHBORS.map(|call| Neighbor::linked(&mut rose, call));
        for (prefix, digits, neighbor) in &entries {
            rose.routes.add(prefix.prefix(*digits), neighbors[*neighbor].via);
        }
        let until = rose.now + crate::config::OUT_OF_ORDER;
        for (neighbor, _) in neighbors.iter().zip(&out_of_order).filter(|(_, marked)| **marked) {
            rose.out_of_order.insert(neighbor.via, until);
        }
        let call = call_request(lci(7), CALLER, "N7LEM");
        neighbors[CALLER_IS].sends(&mut rose, &call);

        let (expected, passed_over) = asked_by_scan(&entries, &out_of_order);
        for asked in &expected {
            for (n, neighbor) in neighbors.iter().enumerate() {
                let heard = if n == *asked { vec![switched(&call, lci(1))] } else { vec![] };
                prop_assert_eq!(neighbor.heard(), heard);
            }
            let refusal = on(lci(1), clear_request(Cause::NotObtainable));
            neighbors[*asked].sends(&mut rose, &refusal);
            let confirmation = on(lci(1), PacketBody::ClearConfirmation);
            prop_assert_eq!(neighbors[*asked].heard(), vec![confirmation]);
        }
        let refused = match (expected.is_empty(), passed_over) {
            (true, false) => refused_here(lci(7), Cause::NotObtainable, &here()),
            (true, true) => refused_here(lci(7), Cause::OutOfOrder, &here()),
            (false, _) => on(lci(7), clear_request(Cause::OutOfOrder)),
        };
        prop_assert_eq!(neighbors[CALLER_IS].heard(), vec![refused]);
    }
}
