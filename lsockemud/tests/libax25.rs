// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

use testkit::wait::polled;

mod support;
use support::PATIENCE;

fn ran(near: &support::Lsockemud, program: &str) -> Output {
    ran_with(near, program, &[])
}

fn ran_with(near: &support::Lsockemud, program: &str, arguments: &[&std::ffi::OsStr]) -> Output {
    let include = [near.libax25.join("include")];
    let libraries = [(near.libax25.join("lib"), "ax25"), (support::librax25(), "rax25")];
    let program = support::compiled(&near.dir, program, &include, &libraries);
    let output = Command::new(program)
        .args(arguments)
        .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
        .output()
        .expect("the program starts");
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_loads_the_axports_ports_whose_interfaces_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::start();
    let axports = format!("{}gone KZ2X-9 1200 255 2 No interface\n", support::AXPORTS);
    std::fs::write(near.libax25.join("etc/ax25/axports"), axports).unwrap();

    let output = ran(&near, "ports");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "ax25_config_load_ports=2\n\
         vhf addr=KZ2X-1\n\
         vhf dev=ax0\n\
         vhf window=2\n\
         vhf paclen=255\n\
         vhf baud=1200\n\
         vhf desc=VHF\n\
         name(ax0)=vhf\n\
         hf addr=KZ2X-3\n\
         hf dev=ax1\n\
         hf window=1\n\
         hf paclen=128\n\
         hf baud=300\n\
         hf desc=HF\n\
         name(ax1)=hf\n\
         port(KZ2X-1)=vhf\n\
         port(KZ2X-3)=hf\n\
         port(KZ2X-5)=(null)\n\
         port(KZ2X-9)=(null)\n\
         port(*)=*\n\
         name(ax2)=(null)\n\
         uhf addr=(null)\n\
         gone addr=(null)\n\
         gone window=0\n"
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_loads_the_nrports_port_whose_netrom_interface_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::start();
    let nrports = format!("{}gone KZ2X-8 GONE 236 No interface\n", support::NRPORTS);
    std::fs::write(near.libax25.join("etc/ax25/nrports"), nrports).unwrap();

    let output = ran(&near, "nrports");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "nr_config_load_ports=1\n\
         netrom addr=KZ2X-2\n\
         netrom dev=nr0\n\
         netrom alias=KZNODE\n\
         netrom paclen=236\n\
         netrom desc=NET/ROM\n\
         name(nr0)=netrom\n\
         port(KZ2X-2)=netrom\n\
         port(KZ2X-8)=(null)\n\
         gone addr=(null)\n\
         gone alias=(null)\n\
         gone paclen=0\n"
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_loads_the_rsports_port_whose_rose_interface_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::rose();
    let rsports = format!("{}gone 3100999999 No interface\n", support::RSPORTS);
    std::fs::write(near.libax25.join("etc/ax25/rsports"), rsports).unwrap();

    let output = ran(&near, "rsports");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "rs_config_load_ports=1\n\
         rose addr=3100123456\n\
         rose dev=rose0\n\
         rose paclen=128\n\
         rose desc=ROSE\n\
         name(rose0)=rose\n\
         port(3100123456)=rose\n\
         port(3100999999)=(null)\n\
         gone addr=(null)\n\
         gone paclen=128\n"
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25s_address_functions_work_in_a_program_linked_with_librax25() {
    let near = support::Lsockemud::start();

    let output = ran(&near, "addresses");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "ax25_aton=72\n\
         ax25_aton call=KZ2Y-7\n\
         ax25_aton ndigis=2\n\
         ax25_aton digipeater 0=RELAY\n\
         ax25_aton digipeater 1=WIDE2-1\n\
         ax25_aton_arglist=72\n\
         ax25_aton_arglist call=KZ2Y-7\n\
         ax25_aton_arglist ndigis=1\n\
         ax25_aton_arglist digipeater 0=RELAY\n\
         ax25_aton_entry=0\n\
         ax25_aton_entry call=KZ2Y-15\n\
         ax25_ntoa=KZ2Y-7\n\
         ax25_cmp=2\n\
         ax25_validate=1\n\
         rose_aton=0\n\
         rose_aton address=3100123456\n\
         rose_ntoa=3100765432\n\
         rose_cmp=1\n\
         strupr=KZ2Y-7\n\
         strlwr=kz2y-7\n"
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_calls_daemon_start_binds_an_ax25_socket_through_librax25_in_the_child() {
    let near = support::Lsockemud::start();
    let written = near.dir.join("daemon.out");

    let output = ran_with(&near, "daemon", &[written.as_os_str()]);
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    let child = polled(PATIENCE, || std::fs::read_to_string(&written).ok())
        .expect("the child writes what it found");
    assert_eq!(
        child,
        "ax25_config_load_ports=2\n\
         daemon_start=1\n\
         socket=descriptor\n\
         bind=0\n\
         getsockname: KZ2X-1 via KZ2X-1 (72 octets)\n\
         close=0\n"
    );
}
