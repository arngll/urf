// SPDX-License-Identifier: ISC

use testkit::simulation::{self, Forwarding};

use super::programs;

fn held(seed: u64) {
    if let Err(failure) = simulation::held(seed, Forwarding::Abtp, programs) {
        panic!("{failure}");
    }
}

#[test]
fn two_stations_forward_their_mail_over_a_faulty_link_by_abtp() {
    held(3);
}

#[test]
#[ignore = "the simulation gate: tools/sim.sh runs it"]
fn seeds() {
    simulation::seeds().for_each(held);
}
