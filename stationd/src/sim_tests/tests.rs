// SPDX-License-Identifier: ISC

use testkit::simulation;

use super::{forwarding, programs};

fn held(seed: u64) {
    if let Err(failure) = simulation::held(seed, forwarding(seed), programs) {
        panic!("{failure}");
    }
}

#[test]
fn two_stations_forward_their_mail_over_a_faulty_link_with_each_fbb_protocol() {
    (1..=4).for_each(held);
}

#[test]
#[ignore = "the simulation gate: tools/sim.sh runs it"]
fn seeds() {
    simulation::seeds().for_each(held);
}
