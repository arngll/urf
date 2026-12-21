// SPDX-License-Identifier: ISC

use std::process::{Command, Output, Stdio};

use testkit::packetd::{Packetd, Station};
use testkit::wait::polled;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::time::timeout;
use urf::types::station;
use urf::wire::rose::Station as RoseStation;

mod support;
use support::{Caller, FAR_X121, Listener, NEAR_X121, PATIENCE, ROSE_USER, x121};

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

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn read_proc_ax25_and_find_link_read_a_circuit_through_a_digipeater_and_a_listener() {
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
    let output = ran(&near, "proc_ax25");
    let common =
        "t1timer=0 t1=16 t2timer=0 t2=3 t3timer=0 t3=768 idletimer=0 idle=0 n2count=0 n2=10";
    let circuit = format!(
        "magic=circuit dev=ax0 src_addr=KZ2X-1 dest_addr=KZ2Y-0 ndigi=1 digi_addr[0]=RELAY-0 \
         st=3 vs=0 vr=0 va=0 {common} rtt=5 window=7 paclen=256 sndq=0 rcvq=0 inode=0"
    );
    let listener = format!(
        "magic=listener dev=ax0 src_addr=KZ2X-1 dest_addr=* ndigi=0 st=0 vs=0 vr=0 va=0 \
         {common} rtt=5 window=2 paclen=256 sndq=0 rcvq=0 inode=0"
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "/proc/net/ax25 magic=circuit ax0 KZ2X-1 KZ2Y-0,RELAY-0 3 0 0 0 0 10 0 3 0 300 0 0 0 \
             10 5 7 256 0 0 0\n\
             /proc/net/ax25 magic=listener ax0 KZ2X-1 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 \
             0 0 0\n\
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
fn read_proc_ax25_route_and_get_call_read_packetds_neighbors_and_the_users_association() {
    let near = support::Lsockemud::associated();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        support::neighbor_added(&near.packetd, "KZ2Z", &["RELAY"]).await;
        support::neighbor_added(&near.packetd, "KZ2Y", &[]).await;
    });

    let output = ran(&near, "proc_routes");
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

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn a_service_speaking_through_libax25io_reads_enotconn_once_its_caller_disconnects() {
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let include = [near.libax25.join("include")];
    let libax25 = near.libax25.join("lib");
    let libraries =
        [(libax25.clone(), "ax25"), (libax25, "ax25io"), (support::librax25(), "rax25")];
    let axio = support::compiled(&near.dir, "axio", &include, &libraries);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut program = tokio::process::Command::new(axio)
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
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

async fn printed_line(stdout: &mut BufReader<tokio::process::ChildStdout>) -> String {
    let mut line = String::new();
    timeout(PATIENCE, stdout.read_line(&mut line))
        .await
        .expect("the program prints a line")
        .unwrap();
    line
}

#[test]
#[ignore = "builds libax25: tools/interop.sh"]
fn libax25s_rose_readers_read_lsockemuds_rose_files_with_a_call_up() {
    let near = support::Lsockemud::rose();
    let far = support::far_rose_node(&near);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let echo = runtime.block_on(Listener::rose(&far.sessions.url(), "KZ2Y-9", FAR_X121));
    let echoed = runtime.spawn(echo.echo());

    let output = ran(&near, "proc_rose");
    let far_end = runtime
        .block_on(async { timeout(PATIENCE, echoed).await })
        .expect("the call is cleared")
        .unwrap();
    let lci = far_end.caller.lci;
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "/proc/net/rose: dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   \
             t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n\
             /proc/net/rose: 3100765432 KZ2Y-9    3100123456 KZ2X-7    rose0 {lci:03X} 00001  3  0  \
             0  0   0 200 180 180   5   0/000     0     0 0\n\
             read_proc_rs dest_addr=3100765432 dest_call=KZ2Y-9 src_addr=3100123456 \
             src_call=KZ2X-7 dev=rose0 lci={lci:03X} neigh=1 st=3 vs=0 vr=0 va=0 t=0 t1=200 t2=180 \
             t3=180 hb=5 sndq=0 rcvq=0\n\
             /proc/net/rose_neigh: addr  callsign  dev  count use mode restart  t0  tf digipeaters\n\
             /proc/net/rose_neigh: 00001 KZ2Y-0    ax0      1   0  DTE      no   0   0\n\
             read_proc_rs_neigh addr=1 call=KZ2Y-0 dev=ax0 count=1 use=0 mode=DTE restart=no t0=0 \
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
    );
    assert_eq!(far_end.heard, Vec::<bytes::Bytes>::new());
}
