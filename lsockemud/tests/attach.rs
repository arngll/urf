// SPDX-License-Identifier: ISC

use testkit::process::env_path;

mod support;
use support::{Exited, Lsockemud, NRPORTS, RSPORTS};

fn attached(near: &Lsockemud, program: &str, ports: (&str, &str), arguments: &[&str]) -> Exited {
    let etc_ax25 = env_path("AX25TOOLS_PREFIX").join("etc/ax25");
    std::fs::create_dir_all(&etc_ax25).unwrap();
    let (file, contents) = ports;
    std::fs::write(etc_ax25.join(file), contents).unwrap();
    support::ax25_tool(near, program, arguments)
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn nrattach_finds_no_free_device_where_every_netrom_interface_is_already_up() {
    let near = Lsockemud::node();
    let before = support::proc_net(&near, "dev");
    assert_eq!(
        attached(&near, "sbin/nrattach", ("nrports", NRPORTS), &["-m", "200", "netrom"]),
        Exited::failed(
            "nrattach: SIOCGIFFLAGS: No such device\n\
              nrattach: cannot find free NET/ROM device\n"
        )
    );
    assert_eq!(
        attached(&near, "sbin/nrattach", ("nrports", NRPORTS), &["nosuch"]),
        Exited::failed("nrattach: cannot find port nosuch in nrports\n")
    );
    assert_eq!(interfaces(&support::proc_net(&near, "dev")), interfaces(&before));
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rsattach_finds_no_free_device_where_every_rose_interface_is_already_up() {
    let near = Lsockemud::rose();
    let before = support::proc_net(&near, "dev");
    assert_eq!(
        attached(&near, "sbin/rsattach", ("rsports", RSPORTS), &["rose"]),
        Exited::failed(
            "rsattach: SIOCGIFFLAGS: No such device\n\
              rsattach: cannot find free Rose device\n"
        )
    );
    assert_eq!(
        attached(&near, "sbin/rsattach", ("rsports", RSPORTS), &["nosuch"]),
        Exited::failed("rsattach: cannot find port nosuch in rsports\n")
    );
    assert_eq!(interfaces(&support::proc_net(&near, "dev")), interfaces(&before));
}

fn interfaces(dev: &str) -> Vec<&str> {
    dev.lines().filter_map(|line| line.split_once(':')).map(|(name, _)| name.trim()).collect()
}
