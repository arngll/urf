// SPDX-License-Identifier: ISC

mod support;
use support::{Exited, Lsockemud, ROSE_USER};

const ROUTES: &str = "callsign  dev  mode digipeaters\n";

fn axparms(near: &Lsockemud, arguments: &[&str]) -> Exited {
    support::ax25_tool(near, "sbin/axparms", arguments)
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axparms_adds_lists_and_deletes_ax25_routes() {
    let near = Lsockemud::start();
    assert_eq!(axparms(&near, &["--route", "add", "vhf", "KZ2Z-1", "KZ2W"]), Exited::succeeded(""));
    assert_eq!(axparms(&near, &["--route", "add", "hf", "KZ2A"]), Exited::succeeded(""));
    let routes = [ROUTES, "KZ2Z-1    ax0     * KZ2W-0\n", "KZ2A-0    ax1     *\n"].concat();
    assert_eq!(support::proc_net(&near, "ax25_route"), routes);
    assert_eq!(axparms(&near, &["--route", "list"]), Exited::succeeded(&format!("{routes}\n")));

    assert_eq!(axparms(&near, &["--route", "del", "vhf", "KZ2Z-1"]), Exited::succeeded(""));
    let routes = [ROUTES, "KZ2A-0    ax1     *\n"].concat();
    assert_eq!(support::proc_net(&near, "ax25_route"), routes);
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axparms_is_refused_a_routes_ip_mode_and_a_default_route_and_names_a_port_that_is_not_in_axports()
{
    let near = Lsockemud::start();
    assert_eq!(
        axparms(&near, &["--route", "add", "vhf", "KZ2Z-1", "--ipmode", "V"]),
        Exited::failed("axparms: SIOCAX25OPTRT: Operation not supported\n")
    );
    assert_eq!(
        axparms(&near, &["--route", "add", "vhf", "default", "KZ2W"]),
        Exited::failed("axparms: SIOCADDRT: Invalid argument\n")
    );
    assert_eq!(
        axparms(&near, &["--route", "add", "nosuch", "KZ2A"]),
        Exited::failed("axparms: invalid port name - nosuch\n")
    );
    let routes = [ROUTES, "KZ2Z-1    ax0     *\n"].concat();
    assert_eq!(support::proc_net(&near, "ax25_route"), routes);
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axparms_adds_shows_and_deletes_the_callsign_associated_with_a_user() {
    let near = Lsockemud::start();
    let user = support::user();
    let uid = rustix::process::getuid().as_raw();
    assert_eq!(axparms(&near, &["--assoc", ROSE_USER, &user]), Exited::succeeded(""));
    assert_eq!(support::proc_net(&near, "ax25_calls"), format!("Policy: 0\n{uid:6} {ROSE_USER}\n"));
    assert_eq!(
        axparms(&near, &["--assoc", "show"]),
        Exited::succeeded(&format!("Userid     Callsign\n{user:<10} {ROSE_USER}\n"))
    );

    assert_eq!(axparms(&near, &["--assoc", ROSE_USER, "delete"]), Exited::succeeded(""));
    assert_eq!(support::proc_net(&near, "ax25_calls"), "Policy: 0\n");
    assert_eq!(
        axparms(&near, &["--assoc", ROSE_USER, "delete"]),
        Exited::failed("axparms: SIOCAX25DELUID: No such file or directory\n")
    );
    assert_eq!(
        axparms(&near, &["--assoc", ROSE_USER, "root"]),
        Exited::failed("axparms: SIOCAX25ADDUID: Invalid argument\n")
    );
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axparms_passes_an_int_for_the_association_policy_where_a_long_is_read_and_is_answered_einval() {
    let near = Lsockemud::start();
    assert_eq!(
        axparms(&near, &["--assoc", "policy", "deny"]),
        Exited::failed("axparms: SIOCAX25NOUID: Invalid argument\n")
    );
    assert_eq!(support::proc_net(&near, "ax25_calls"), "Policy: 0\n");
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axparms_built_without_forwarding_says_so_and_asks_nothing_of_lsockemud() {
    let near = Lsockemud::start();
    let forwarded = Exited {
        stdout: String::new(),
        stderr: "axparms: Not compiled in with forwarding option.\n".to_owned(),
        code: Some(0),
    };
    assert_eq!(axparms(&near, &["--forward", "vhf", "hf"]), forwarded);
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axparms_sets_an_interface_to_the_callsign_it_has_and_is_refused_any_other() {
    let near = Lsockemud::start();
    assert_eq!(axparms(&near, &["--setcall", "ax0", "KZ2X-1"]), Exited::succeeded(""));
    assert_eq!(
        axparms(&near, &["--setcall", "ax0", "KZ2X-9"]),
        Exited::failed("axparms: SIOCSIFHWADDR: Operation not permitted\n")
    );
    assert_eq!(
        axparms(&near, &["--setcall", "eth9", "KZ2X-9"]),
        Exited::failed("axparms: SIOCSIFHWADDR: No such device\n")
    );
}
