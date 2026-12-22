// SPDX-License-Identifier: ISC

mod support;
use support::{Exited, Lsockemud};

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn kissparms_is_refused_since_packetd_owns_the_tncs_parameters() {
    let near = Lsockemud::start();
    let kissparms = |arguments: &[&str]| support::ax25_tool(&near, "sbin/kissparms", arguments);
    let refused = Exited::failed("kissparms: sendto: Operation not supported\n");
    assert_eq!(kissparms(&["-p", "vhf", "-t", "300"]), refused);
    assert_eq!(kissparms(&["-p", "vhf", "-x"]), refused);
    assert_eq!(
        kissparms(&["-p", "nosuch", "-t", "300"]),
        Exited::failed("kissparms: invalid port name - nosuch\n")
    );
}
