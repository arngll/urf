// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use testkit::log_dir;
use testkit::packetd::{Netrom, Packetd, Station};
use testkit::process::env_path;
use testkit::wait::polled;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::time::timeout;
use urf::types::station;
use urf::wire::rose::Station as RoseStation;
use urf::wire::station::NeighborOptions;

mod support;
use support::{Caller, FAR_X121, Listener, NEAR_X121, PATIENCE, ROSE_USER, x121};

#[derive(Debug, Clone, Copy)]
enum Linking {
    Libax25ThenLibrax25,
    Librax25,
}

fn ran(near: &support::Lsockemud, linking: Linking, program: &str) -> Output {
    ran_with(near, linking, program, &[])
}

fn ran_with(
    near: &support::Lsockemud,
    linking: Linking,
    program: &str,
    arguments: &[&std::ffi::OsStr],
) -> Output {
    let include = [near.libax25.join("include")];
    let libax25 = near.libax25.join("lib");
    let librax25 = (support::librax25(), "rax25");
    let libraries = match linking {
        Linking::Libax25ThenLibrax25 => vec![(libax25.as_path(), "ax25"), librax25],
        Linking::Librax25 => vec![librax25],
    };
    let program = support::compiled(&near.dir, program, &include, &libraries);
    let output = Command::new(program)
        .args(arguments)
        .envs(near.environment())
        .output()
        .expect("the program starts");
    assert!(
        output.status.success(),
        "{linking:?}: {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn ran_with_each(near: &support::Lsockemud, program: &str) -> Output {
    let output = ran(near, Linking::Libax25ThenLibrax25, program);
    assert_eq!(ran(near, Linking::Librax25, program), output);
    output
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn each_library_loads_every_axports_port_and_names_a_device_for_those_lsockemud_serves() {
    let near = support::Lsockemud::start();
    let axports = format!("{}gone KZ2X-9 1200 255 2 No interface\n", support::AXPORTS);
    std::fs::write(near.libax25.join("etc/ax25/axports"), axports).unwrap();

    let output = ran_with_each(&near, "ports");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "ax25_config_load_ports=4\n\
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
         uhf addr=KZ2X-5\n\
         uhf dev=(null)\n\
         uhf window=7\n\
         uhf paclen=255\n\
         uhf baud=9600\n\
         uhf desc=UHF\n\
         gone addr=KZ2X-9\n\
         gone dev=(null)\n\
         gone window=2\n\
         gone paclen=255\n\
         gone baud=1200\n\
         gone desc=No interface\n\
         port(KZ2X-1)=vhf\n\
         port(KZ2X-3)=hf\n\
         port(KZ2X-5)=uhf\n\
         port(KZ2X-9)=gone\n\
         port(*)=*\n\
         name(ax2)=(null)\n\
         uhf addr=KZ2X-5\n\
         gone addr=KZ2X-9\n\
         gone window=2\n"
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn each_library_loads_the_nrports_port_whose_netrom_interface_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::start();
    let nrports = format!("{}gone KZ2X-8 GONE 236 No interface\n", support::NRPORTS);
    std::fs::write(near.libax25.join("etc/ax25/nrports"), nrports).unwrap();

    let output = ran_with_each(&near, "nrports");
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
fn each_library_loads_the_rsports_port_whose_rose_interface_lsockemud_serves_up_from_packetd() {
    let near = support::Lsockemud::rose();
    let rsports = format!("{}gone 3100999999 No interface\n", support::RSPORTS);
    std::fs::write(near.libax25.join("etc/ax25/rsports"), rsports).unwrap();

    let output = ran_with_each(&near, "rsports");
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
fn the_address_functions_of_each_library_give_a_program_the_same_answers() {
    let near = support::Lsockemud::start();

    let output = ran_with_each(&near, "addresses");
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

fn answers_of_libax25_alone(program: &str) -> String {
    let dir = log_dir();
    let compiled = compiled_with_libax25(program, &dir, &[]);
    answers(Command::new(compiled))
}

fn compiled_with_libax25(program: &str, dir: &Path, others: &[(&Path, &str)]) -> PathBuf {
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../librax25/tests/c/{program}.c"));
    let libax25 = env_path("LIBAX25_PREFIX").join("lib");
    let mut libraries = vec![(libax25.as_path(), "ax25")];
    libraries.extend_from_slice(others);
    support::compiled_from(&source, dir, &[], &libraries)
}

fn answers(mut program: Command) -> String {
    let output = program.output().expect("the program starts");
    assert!(output.status.success(), "{}", output.status);
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25s_address_functions_give_the_answers_that_librax25s_are_tested_against() {
    let expected = include_str!("../../librax25/tests/c/convert.txt");
    assert_eq!(answers_of_libax25_alone("convert"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25s_address_functions_depart_from_librax25s_as_the_design_lists() {
    let expected = include_str!("../../librax25/tests/c/convert_departures.libax25.txt");
    assert_eq!(answers_of_libax25_alone("convert_departures"), expected);
}

fn answers_from_ports(program: &str, file: &str) -> String {
    let dir = log_dir();
    let mut command = Command::new(compiled_with_libax25(program, &dir, &[]));
    command.arg(env_path("LIBAX25_PREFIX").join("etc/ax25").join(file));
    answers(command)
}

fn answers_from_ports_and_interfaces(
    near: &support::Lsockemud,
    program: &str,
    file: &str,
) -> String {
    let librax25 = [(support::librax25(), "rax25")];
    let mut command = Command::new(compiled_with_libax25(program, &near.dir, &librax25));
    command.arg(near.libax25.join("etc/ax25").join(file));
    command.envs(near.environment());
    answers(command)
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_answers_from_axports_as_librax25_is_tested_to() {
    let expected = include_str!("../../librax25/tests/c/axports.txt");
    assert_eq!(answers_from_ports("axports", "axports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_answers_from_axports_and_lsockemuds_interfaces_as_librax25_is_tested_to() {
    let near = support::Lsockemud::start();
    let expected = include_str!("../../librax25/tests/c/axports.interfaces.txt");
    assert_eq!(answers_from_ports_and_interfaces(&near, "axports", "axports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_departs_from_librax25_on_axports_as_the_design_lists() {
    let expected = include_str!("../../librax25/tests/c/axports_departures.libax25.txt");
    assert_eq!(answers_from_ports("axports_departures", "axports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_answers_from_nrports_as_librax25_is_tested_to() {
    let expected = include_str!("../../librax25/tests/c/nrports.txt");
    assert_eq!(answers_from_ports("nrports", "nrports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_answers_from_nrports_and_lsockemuds_interfaces_as_librax25_is_tested_to() {
    let near = support::Lsockemud::node();
    let expected = include_str!("../../librax25/tests/c/nrports.interfaces.txt");
    assert_eq!(answers_from_ports_and_interfaces(&near, "nrports", "nrports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_departs_from_librax25_on_nrports_as_the_design_lists() {
    let expected = include_str!("../../librax25/tests/c/nrports_departures.libax25.txt");
    assert_eq!(answers_from_ports("nrports_departures", "nrports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_answers_from_rsports_as_librax25_is_tested_to() {
    let expected = include_str!("../../librax25/tests/c/rsports.txt");
    assert_eq!(answers_from_ports("rsports", "rsports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_answers_from_rsports_and_lsockemuds_interfaces_as_librax25_is_tested_to() {
    let near = support::Lsockemud::rose();
    let expected = include_str!("../../librax25/tests/c/rsports.interfaces.txt");
    assert_eq!(answers_from_ports_and_interfaces(&near, "rsports", "rsports"), expected);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25_departs_from_librax25_on_rsports_as_the_design_lists() {
    let expected = include_str!("../../librax25/tests/c/rsports_departures.libax25.txt");
    assert_eq!(answers_from_ports("rsports_departures", "rsports"), expected);
}

fn a_daemon_binds_an_ax25_socket(linking: Linking) {
    let near = support::Lsockemud::start();
    let written = near.dir.join("daemon.out");

    let output = ran_with(&near, linking, "daemon", &[written.as_os_str()]);
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    let child = polled(PATIENCE, || std::fs::read_to_string(&written).ok())
        .expect("the child writes what it found");
    assert_eq!(
        child,
        "ax25_config_load_ports=3\n\
         daemon_start=1\n\
         socket=descriptor\n\
         bind=0\n\
         getsockname: KZ2X-1 via KZ2X-1 (72 octets)\n\
         close=0\n"
    );
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_calls_libax25s_daemon_start_binds_an_ax25_socket_in_the_child() {
    a_daemon_binds_an_ax25_socket(Linking::Libax25ThenLibrax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_program_that_calls_librax25s_daemon_start_binds_an_ax25_socket_in_the_child() {
    a_daemon_binds_an_ax25_socket(Linking::Librax25);
}

fn a_circuit_and_a_listener_are_read(linking: Linking) {
    let near = support::Lsockemud::start();
    let far = Packetd::start(
        &near.bins,
        &near.dir,
        "kz2y",
        &Station::new("KZ2Y", &near.ether.at).port("vhf", "2m"),
    );
    let digipeater =
        Station::new("KZ2Z", &near.ether.at).port("vhf", "2m").digipeat("vhf", "RELAY");
    let _digipeater = Packetd::start(&near.bins, &near.dir, "kz2z", &digipeater);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let echo = runtime.block_on(Listener::ax25(&far.sessions.url(), "KZ2Y"));
    let echoed = runtime.spawn(echo.echo());
    let output = ran(&near, linking, "proc_ax25");
    let common =
        "t1timer=0 t1=10 t2timer=0 t2=3 t3timer=0 t3=300 idletimer=0 idle=0 n2count=0 n2=10";
    let circuit = format!(
        "magic=circuit dev=ax0 src_addr=KZ2X-1 dest_addr=KZ2Y-0 ndigi=1 digi_addr[0]=RELAY-0 \
         st=3 vs=0 vr=0 va=0 {common} rtt=5 window=7 paclen=256 sndq=0 rcvq=0 inode=circuit"
    );
    let listener = format!(
        "magic=listener dev=ax0 src_addr=KZ2X-1 dest_addr=* ndigi=0 st=0 vs=0 vr=0 va=0 \
         {common} rtt=5 window=2 paclen=256 sndq=0 rcvq=0 inode=listener"
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "/proc/net/ax25 magic=circuit ax0 KZ2X-1 KZ2Y-0,RELAY-0 3 0 0 0 0 10 0 3 0 300 0 0 0 \
             10 5 7 256 0 0 inode=circuit\n\
             /proc/net/ax25 magic=listener ax0 KZ2X-1 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 \
             0 0 inode=listener\n\
             read_proc_ax25 {listener}\n\
             read_proc_ax25 {circuit}\n\
             find_link(KZ2X-1, KZ2Y-0, ax0) {circuit}\n\
             find_link(KZ2X-1, KZ2Z-0, ax0)=(null)\n"
        )
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    let far_end = runtime
        .block_on(async { timeout(PATIENCE, echoed).await })
        .expect("the circuit closes")
        .unwrap();
    assert_eq!(far_end.caller.remote, station::Id::try_from("KZ2X-1").unwrap());
    assert_eq!(far_end.heard, Vec::<bytes::Bytes>::new());
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn read_proc_ax25_and_find_link_read_a_circuit_through_a_digipeater_and_a_listener() {
    a_circuit_and_a_listener_are_read(Linking::Libax25ThenLibrax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn librax25s_read_proc_ax25_and_find_link_read_the_same_circuit_and_listener() {
    a_circuit_and_a_listener_are_read(Linking::Librax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn read_proc_ax25_route_and_get_call_read_packetds_neighbors_and_the_users_association() {
    let near = support::Lsockemud::associated();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        support::neighbor_added(&near.packetd, "KZ2Z", &["RELAY"], NeighborOptions::default())
            .await;
        support::neighbor_added(&near.packetd, "KZ2Y", &[], NeighborOptions::default()).await;
    });

    let output = ran_with_each(&near, "proc_routes");
    let uid = rustix::process::getuid().as_raw();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "/proc/net/ax25_route: callsign  dev  mode digipeaters\n\
             /proc/net/ax25_route: KZ2Y-0    ax0     *\n\
             /proc/net/ax25_route: KZ2Z-0    ax0     * RELAY-0\n\
             read_proc_ax25_route call=KZ2Y-0 dev=ax0 cnt=0 t=0\n\
             read_proc_ax25_route call=KZ2Z-0 dev=ax0 cnt=0 t=0\n\
             /proc/net/ax25_calls: Policy: 0\n\
             /proc/net/ax25_calls: {uid:>6} KZ2X-7\n\
             get_call(own)=KZ2X-7\n\
             get_call(other)=(null)\n"
        )
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
}

fn a_service_reads_enotconn_once_its_caller_disconnects(linking: Linking) {
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let include = [near.libax25.join("include")];
    let libax25 = near.libax25.join("lib");
    let librax25 = (support::librax25(), "rax25");
    let libraries = match linking {
        Linking::Libax25ThenLibrax25 => {
            vec![(libax25.as_path(), "ax25"), (libax25.as_path(), "ax25io"), librax25]
        }
        Linking::Librax25 => vec![librax25],
    };
    let axio = support::compiled(&near.dir, "axio", &include, &libraries);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut program = tokio::process::Command::new(axio)
            .envs(near.environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("the program starts");
        let mut stdout = BufReader::new(program.stdout.take().unwrap());
        assert_eq!(printed_line(&mut stdout).await, "listening\n");

        let mut caller = Caller::call(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.heard().await, &b"hello from axio\r"[..]);
        assert_eq!(printed_line(&mut stdout).await, "axio_printf=16\n");
        assert_eq!(printed_line(&mut stdout).await, "axio_flush=16\n");
        caller.send(b"hello from the far station\r").await;
        assert_eq!(
            printed_line(&mut stdout).await,
            "axio_gets=26 line=hello from the far station errno=0\n"
        );
        drop(caller);

        let mut rest = String::new();
        timeout(PATIENCE, stdout.read_to_string(&mut rest))
            .await
            .expect("the program closes its output")
            .unwrap();
        let output = timeout(PATIENCE, program.wait_with_output())
            .await
            .expect("the program exits")
            .unwrap();
        assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
        assert!(output.status.success(), "{}", output.status);
        assert_eq!(rest, "axio_gets=0 line= errno=ENOTCONN\n");
    });
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_service_speaking_through_libax25io_reads_enotconn_once_its_caller_disconnects() {
    a_service_reads_enotconn_once_its_caller_disconnects(Linking::Libax25ThenLibrax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_service_speaking_through_librax25s_streams_reads_enotconn_once_its_caller_disconnects() {
    a_service_reads_enotconn_once_its_caller_disconnects(Linking::Librax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25io_and_librax25_read_each_others_compressed_lines() {
    let dir = log_dir();
    let prefix = env_path("LIBAX25_PREFIX");
    let include = [prefix.join("include")];
    let libax25 = prefix.join("lib");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/c/compressed.c");
    let linked_with = |name: &str, library: (&Path, &str)| {
        let dir = dir.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        support::compiled_from(&source, &dir, &include, &[library])
    };
    let libax25 = linked_with("libax25", (&libax25, "ax25io"));
    let librax25 = linked_with("librax25", (support::librax25(), "rax25"));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (first, second) in [(&libax25, &librax25), (&librax25, &libax25)] {
        let (near, far) = UnixStream::pair().unwrap();
        let (first, second) = runtime.block_on(async {
            let first = speaking(first, "KZ2X", "first", near);
            let second = speaking(second, "KZ2Y", "second", far);
            timeout(PATIENCE, async { tokio::join!(first, second) })
                .await
                .expect("the programs exit")
        });
        assert_eq!(
            first,
            "axio_compr=0\n\
             axio_gets=26 line 0 of turn 1 from KZ2Y\n\
             axio_gets=26 line 1 of turn 1 from KZ2Y\n\
             axio_gets=26 line 2 of turn 1 from KZ2Y\n"
        );
        assert_eq!(
            second,
            "axio_compr=0\n\
             axio_gets=26 line 0 of turn 1 from KZ2X\n\
             axio_gets=26 line 1 of turn 1 from KZ2X\n\
             axio_gets=26 line 2 of turn 1 from KZ2X\n\
             axio_gets=26 line 0 of turn 2 from KZ2X\n\
             axio_gets=26 line 1 of turn 2 from KZ2X\n\
             axio_gets=26 line 2 of turn 2 from KZ2X\n"
        );
    }
}

async fn speaking(program: &Path, name: &str, turn: &str, connection: UnixStream) -> String {
    let input = OwnedFd::from(connection.try_clone().unwrap());
    let output = tokio::process::Command::new(program)
        .args([name, turn])
        .stdin(input)
        .stdout(OwnedFd::from(connection))
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the program starts")
        .wait_with_output()
        .await
        .unwrap();
    let printed = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{}: {printed}", output.status);
    printed
}

async fn printed_line(stdout: &mut BufReader<tokio::process::ChildStdout>) -> String {
    let mut line = String::new();
    timeout(PATIENCE, stdout.read_line(&mut line))
        .await
        .expect("the program prints a line")
        .unwrap();
    line
}

fn inode_printed(printed: &str) -> u64 {
    let inode = printed.lines().find_map(|line| line.strip_prefix("inode="));
    inode.expect("the program prints its socket's inode").parse().unwrap()
}

fn the_rose_files_are_read(linking: Linking) {
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let echo = runtime.block_on(Listener::rose(&far.sessions.url(), "KZ2Y-9", FAR_X121));
    let echoed = runtime.spawn(echo.echo());

    let output = ran(&near, linking, "proc_rose");
    let far_end = runtime
        .block_on(async { timeout(PATIENCE, echoed).await })
        .expect("the call is cleared")
        .unwrap();
    let lci = far_end.caller.lci;
    let role = runtime.block_on(support::rose_role_toward(&near.packetd, "KZ2Y"));
    let printed = String::from_utf8(output.stdout).unwrap();
    let inode = inode_printed(&printed);
    assert_eq!(
        printed,
        format!(
            "inode={inode}\n\
             /proc/net/rose: dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   \
             t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n\
             /proc/net/rose: 3100765432 KZ2Y-9    3100123456 KZ2X-7    rose0 {lci:03X} 00001  3  0  \
             0  0   0 200 180 180   5   0/000     0     0 {inode}\n\
             read_proc_rs dest_addr=3100765432 dest_call=KZ2Y-9 src_addr=3100123456 \
             src_call=KZ2X-7 dev=rose0 lci={lci:03X} neigh=1 st=3 vs=0 vr=0 va=0 t=0 t1=200 t2=180 \
             t3=180 hb=5 sndq=0 rcvq=0\n\
             /proc/net/rose_neigh: addr  callsign  dev  count use mode restart  t0  tf digipeaters\n\
             /proc/net/rose_neigh: 00001 KZ2Y-0    ax0      1   1  {role}     yes   0   0\n\
             read_proc_rs_neigh addr=1 call=KZ2Y-0 dev=ax0 count=1 use=1 mode={role} restart=yes t0=0 \
             tf=0\n\
             /proc/net/rose_nodes: address    mask n neigh neigh neigh\n\
             /proc/net/rose_nodes: 3100765432 0010 1 00001\n\
             read_proc_rs_nodes address=3100765432 mask=10 n=1 neigh1=1 neigh2=0 neigh3=0\n\
             /proc/net/rose_routes: lci  address     callsign   neigh  <-> lci  address     \
             callsign   neigh\n\
             read_proc_rs_routes=(null)\n"
        )
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert_eq!(
        far_end.caller.remote,
        RoseStation { address: x121(NEAR_X121), ax25: station::Id::try_from(ROSE_USER).unwrap() }
            .into()
    );
    assert_eq!(far_end.heard, Vec::<bytes::Bytes>::new());
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25s_rose_readers_read_lsockemuds_rose_files_with_a_call_up() {
    the_rose_files_are_read(Linking::Libax25ThenLibrax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn librax25s_rose_readers_read_lsockemuds_rose_files_with_a_call_up() {
    the_rose_files_are_read(Linking::Librax25);
}

fn the_netrom_files_are_read(linking: Linking) {
    let near = support::Lsockemud::node_with(Netrom::every(3600));
    let kz2y = Station::new("KZ2Y", &near.ether.at)
        .port("vhf", "2m")
        .block(&Netrom::every(1).kdl())
        .netrom_route(r#"route "KZ2X" port="vhf" quality=200"#);
    let kz2y = Packetd::start(&near.bins, &near.dir, "kz2y", &kz2y);
    let kz2z = Station::new("KZ2Z", &near.ether.at)
        .port_with("vhf", "2m", "netrom {\n    quality 10\n}")
        .block(&Netrom::every(1).kdl());
    let kz2z = Packetd::start(&near.bins, &near.dir, "kz2z", &kz2z);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let echo = runtime.block_on(Listener::netrom(&kz2y.sessions.url(), "KZ2Y", Some("KZYNOD")));
    let _kz2z_node =
        runtime.block_on(Listener::netrom(&kz2z.sessions.url(), "KZ2Z", Some("KZZNOD")));
    let echoed = runtime.spawn(echo.echo());
    let expected = [
        ("KZ2Y", "KZYNOD", "KZ2Y", 200),
        ("KZ2Z", "KZZNOD", "KZ2Z", 200),
        ("KZ2Z", "KZZNOD", "KZ2Y", 140),
    ];
    runtime.block_on(support::routed(&near.packetd, &expected));

    let output = ran(&near, linking, "proc_netrom");
    let far_end = runtime
        .block_on(async { timeout(PATIENCE, echoed).await })
        .expect("the circuit closes")
        .unwrap();
    let timers = "t1timer=0 t1=120 t2timer=0 t2=5 t4timer=0 t4=180 idletimer=0 idle=0";
    let kz2y_neighbor = "addr=1 call=KZ2Y-0 dev=ax0 qual=200 lock=0 cnt=2";
    let kz2z_neighbor = "addr=2 call=KZ2Z-0 dev=ax0 qual=200 lock=0 cnt=1";
    let kz2y_node = "call=KZ2Y-0 alias=KZYNOD w=1 n=1 qual1=200 obs1=6 addr1=1 qual2=0 obs2=0 \
                     addr2=0 qual3=0 obs3=0 addr3=0";
    let kz2z_node = "call=KZ2Z-0 alias=KZZNOD w=1 n=2 qual1=200 obs1=6 addr1=2 qual2=140 obs2=6 \
                     addr2=1 qual3=0 obs3=0 addr3=0";
    let printed = String::from_utf8(output.stdout).unwrap();
    let inode = inode_printed(&printed);
    assert_eq!(
        printed,
        format!(
            "nr_config_load_ports=1\n\
             inode={inode}\n\
             /proc/net/nr: user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     \
             t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n\
             /proc/net/nr: KZ2X-2    KZ2Y-0    KZ2X-2    nr0  00/00 00/00  3   0   0   0   0/120  \
             0/05   0/180   0/000  0/03   4     0     0 {inode}\n\
             read_proc_nr user_addr=KZ2X-2 dest_node=KZ2Y-0 src_node=KZ2X-2 dev=nr0 \
             my_circuit=00/00 ur_circuit=00/00 st=3 vs=0 vr=0 va=0 {timers} n2count=0 n2=3 \
             window=4 sndq=0 rcvq=0 inode={inode}\n\
             /proc/net/nr_neigh: addr  callsign  dev  qual lock count failed digipeaters\n\
             /proc/net/nr_neigh: 00001 KZ2Y-0    ax0   200    0     2      0\n\
             /proc/net/nr_neigh: 00002 KZ2Z-0    ax0   200    0     1      0\n\
             read_proc_nr_neigh {kz2z_neighbor}\n\
             read_proc_nr_neigh {kz2y_neighbor}\n\
             /proc/net/nr_nodes: callsign  mnemonic w n qual obs neigh qual obs neigh qual obs \
             neigh\n\
             /proc/net/nr_nodes: KZ2Y-0    KZYNOD   1 1  200   6 00001\n\
             /proc/net/nr_nodes: KZ2Z-0    KZZNOD   1 2  200   6 00002  140   6 00001\n\
             read_proc_nr_nodes call=KZ2X-2 alias=KZNODE w=1 n=0 qual1=255 obs1=6 addr1=0 qual2=0 \
             obs2=0 addr2=0 qual3=0 obs3=0 addr3=0\n\
             read_proc_nr_nodes {kz2y_node}\n\
             read_proc_nr_nodes {kz2z_node}\n\
             find_neigh(2) {kz2z_neighbor}\n\
             find_neigh(3)=(null)\n\
             find_node(KZ2Y-0) {kz2y_node}\n\
             find_node(KZZNOD) {kz2z_node}\n\
             find_node(KZ2W-0)=(null)\n"
        )
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    let caller = urf::wire::netrom::Address {
        node: station::Id::try_from("KZ2X").unwrap(),
        user: station::Id::try_from("KZ2X-2").unwrap(),
    };
    assert_eq!(far_end.caller.remote, caller);
    assert_eq!(far_end.heard, Vec::<bytes::Bytes>::new());
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25s_netrom_readers_read_lsockemuds_netrom_files_with_a_circuit_up() {
    the_netrom_files_are_read(Linking::Libax25ThenLibrax25);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn librax25s_netrom_readers_read_lsockemuds_netrom_files_with_a_circuit_up() {
    the_netrom_files_are_read(Linking::Librax25);
}

const AX25_RESTARTED: &str = "ax25 restart: SA_RESTART set\n\
     connect = -1 errno 115 (Operation now in progress) after 2.0s alarms 1\n\
     connect again = -1 errno 115 (Operation now in progress) after 2.0s alarms 1\n\
     poll = 0 revents 0x0\n\
     SO_ERROR = 0 (Success)\n\
     send = -1 errno 11 (Resource temporarily unavailable) after 2.0s alarms 1\n\
     connect third = -1 errno 115 (Operation now in progress) after 2.0s alarms 1\n";

const AX25_INTERRUPTED: &str = "ax25 norestart: SA_RESTART clear\n\
     connect = -1 errno 4 (Interrupted system call) after 2.0s alarms 1\n\
     connect again = -1 errno 115 (Operation now in progress) after 2.0s alarms 1\n\
     poll = 0 revents 0x0\n\
     SO_ERROR = 0 (Success)\n\
     send = -1 errno 11 (Resource temporarily unavailable) after 2.0s alarms 1\n\
     connect third = -1 errno 115 (Operation now in progress) after 2.0s alarms 1\n";

const NETROM_RESTARTED: &str = "netrom restart: SA_RESTART set\n\
     connect = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n\
     connect again = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n\
     poll = 0 revents 0x0\n\
     SO_ERROR = 0 (Success)\n\
     send = -1 errno 11 (Resource temporarily unavailable) after 2.0s alarms 1\n\
     connect third = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n";

const NETROM_INTERRUPTED: &str = "netrom norestart: SA_RESTART clear\n\
     connect = -1 errno 4 (Interrupted system call) after 2.0s alarms 1\n\
     connect again = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n\
     poll = 0 revents 0x0\n\
     SO_ERROR = 0 (Success)\n\
     send = -1 errno 11 (Resource temporarily unavailable) after 2.0s alarms 1\n\
     connect third = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n";

const ROSE_RESTARTED: &str = "rose restart: SA_RESTART set\n\
     connect = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n\
     connect again = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n\
     poll = 0 revents 0x0\n\
     SO_ERROR = 0 (Success)\n\
     send = -1 errno 11 (Resource temporarily unavailable) after 2.0s alarms 1\n\
     connect third = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n";

const ROSE_INTERRUPTED: &str = "rose norestart: SA_RESTART clear\n\
     connect = -1 errno 4 (Interrupted system call) after 2.0s alarms 1\n\
     connect again = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n\
     poll = 0 revents 0x0\n\
     SO_ERROR = 0 (Success)\n\
     send = -1 errno 11 (Resource temporarily unavailable) after 2.0s alarms 1\n\
     connect third = -1 errno 114 (Operation already in progress) after 2.0s alarms 1\n";

fn connect_interrupted_by_alarm(near: &support::Lsockemud, family: &str, handler: &str) -> String {
    let include = [near.libax25.join("include")];
    let libax25 = near.libax25.join("lib");
    let libraries = [(libax25.as_path(), "ax25"), (support::librax25(), "rax25")];
    let program = support::compiled(&near.dir, "connsig", &include, &libraries);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let output = runtime.block_on(async {
        let run = tokio::process::Command::new(program)
            .args([family, handler])
            .envs(near.environment())
            .kill_on_drop(true)
            .output();
        timeout(PATIENCE, run).await.expect("connsig exits in time").unwrap()
    });
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
    String::from_utf8(output.stdout).unwrap().lines().map(with_the_elapsed_time_bounded).collect()
}

fn with_the_elapsed_time_bounded(line: &str) -> String {
    let Some((before, after)) = line.split_once(" after ") else { return format!("{line}\n") };
    let (elapsed, rest) = after.split_once("s ").unwrap_or_else(|| panic!("{line}"));
    let elapsed: f64 = elapsed.parse().unwrap_or_else(|why| panic!("{line}: {why}"));
    assert!((2.0..3.0).contains(&elapsed), "{line}: not between 2.0 and 3.0 seconds");
    format!("{before} after 2.0s {rest}\n")
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_blocking_ax25_connect_a_restarting_handler_interrupts_is_einprogress_as_in_the_kernel() {
    let near = support::Lsockemud::start();
    assert_eq!(connect_interrupted_by_alarm(&near, "ax25", "restart"), AX25_RESTARTED);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_blocking_ax25_connect_a_handler_without_sa_restart_interrupts_is_eintr_as_in_the_kernel() {
    let near = support::Lsockemud::start();
    assert_eq!(connect_interrupted_by_alarm(&near, "ax25", "norestart"), AX25_INTERRUPTED);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_blocking_netrom_connect_a_restarting_handler_interrupts_is_ealready_as_in_the_kernel() {
    let near = support::Lsockemud::node_neighboring("N0DE-1");
    assert_eq!(connect_interrupted_by_alarm(&near, "netrom", "restart"), NETROM_RESTARTED);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_blocking_netrom_connect_a_handler_without_sa_restart_interrupts_is_eintr_as_in_the_kernel() {
    let near = support::Lsockemud::node_neighboring("N0DE-1");
    assert_eq!(connect_interrupted_by_alarm(&near, "netrom", "norestart"), NETROM_INTERRUPTED);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_blocking_rose_connect_a_restarting_handler_interrupts_is_ealready_as_in_the_kernel() {
    let near = support::Lsockemud::rose();
    assert_eq!(connect_interrupted_by_alarm(&near, "rose", "restart"), ROSE_RESTARTED);
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_blocking_rose_connect_a_handler_without_sa_restart_interrupts_is_eintr_as_in_the_kernel() {
    let near = support::Lsockemud::rose();
    assert_eq!(connect_interrupted_by_alarm(&near, "rose", "norestart"), ROSE_INTERRUPTED);
}
