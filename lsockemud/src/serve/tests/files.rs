// SPDX-License-Identifier: ISC

use urf::ax25::wire::NeighborLink;
use urf::station::wire::{Neighbor, NeighborOptions, NeighborStatus};

use super::*;

const SIOCAX25GETUID: u64 = 0x89e0;
const SIOCAX25ADDUID: u64 = 0x89e1;
const SIOCAX25DELUID: u64 = 0x89e2;
const SIOCAX25NOUID: u64 = 0x89e3;

fn sixteen(call: [u8; 7]) -> Vec<u8> {
    sockaddr_ax25(call, 0, &[])[..16].to_vec()
}

fn neighbor_heard(address: &str, port: &str, via: &[&str]) -> NeighborStatus {
    NeighborStatus {
        neighbor: Neighbor {
            port: port.parse::<port::Name>().unwrap(),
            address: id(address),
            via: Digipeaters::new(via.iter().map(|hop| id(hop)).collect()).unwrap(),
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        },
        configured: false,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    }
}

fn associations() -> Vec<User> {
    vec![
        User { uid: Uid::from_raw(4000), id: id("KZ2X") },
        User { uid: Uid::from_raw(17), id: id("KZ2X-3") },
    ]
}

fn cookie(socket: &OwnedFd) -> u64 {
    sockopt::socket_cookie(socket).unwrap()
}

#[tokio::test]
async fn proc_net_ax25_has_a_line_for_each_bound_ax25_socket_newest_first() {
    let (lsockemud, recorder, connected) = on_a_circuit().await;
    let figures = Figures {
        round_trip: Some(Duration::from_secs(2)),
        unsent: 300,
        sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        ..Figures::default()
    };
    recorder.figures_as(Some(figures));
    let listener = lsockemud.listening(5).await;
    let (datagram, _) = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await;
    let every_port = bind(sockaddr_ax25(KZ2X_7, 1, &[NULL]));
    assert_eq!(lsockemud.call(&datagram, every_port).await, done(&[]));
    let _unbound = lsockemud.ax25().await;
    let (_netrom, _) = lsockemud.made(AF_NETROM, SOCK_SEQPACKET, 0).await;
    let (_monitor, _) = lsockemud.made(AF_PACKET, SOCK_PACKET, ETH_P_AX25).await;
    let expected = format!(
        "{:016x} ??? KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 {}\n\
         {:016x} ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 {}\n\
         {:016x} ax0 KZ2X-7 N0CALL-0,G4KLX-0 3 5 3 2 0 10 0 3 0 300 0 0 0 10 2 4 256 300 0 {}\n",
        cookie(&datagram),
        inode(&datagram),
        cookie(&listener),
        inode(&listener),
        cookie(&connected),
        inode(&connected),
    );
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, expected);
}

#[tokio::test]
async fn proc_net_ax25_lists_packetds_links_to_its_neighbors_after_the_sockets() {
    let (lsockemud, recorder) = recorded().await;
    recorder.neighbor_links_as(vec![NeighborLink {
        neighbor: id("W1AW"),
        port: "vhf".parse::<port::Name>().unwrap(),
        local: id("NJ7P-2"),
        via: Digipeaters::DIRECT,
        effective: None,
        round_trip: None,
        sequence: SequenceNumbers::default(),
        call: None,
    }]);
    let listener = lsockemud.listening(5).await;
    let expected = format!(
        "{:016x} ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 {}\n\
         0000000000000000 ax0 NJ7P-2 W1AW-0 1 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 * * *\n",
        cookie(&listener),
        inode(&listener),
    );
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, expected);
}

#[tokio::test]
async fn a_socket_closed_has_no_line_in_proc_net_ax25() {
    let (lsockemud, _recorder) = recorded().await;
    let closing = lsockemud.bound_on_vhf().await;
    let kept = lsockemud.bound_on_vhf().await;
    let mut live = lsockemud.table.live();
    forgotten(&mut live, closing).await;
    let expected = format!(
        "{:016x} ax0 KZ2X-7 * 0 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 256 0 0 {}\n",
        cookie(&kept),
        inode(&kept),
    );
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, expected);
}

#[tokio::test]
async fn proc_net_ax25_route_has_a_line_for_each_neighbor_packetd_lists_with_its_interface() {
    let (lsockemud, recorder) = recorded().await;
    recorder.neighbors_as(vec![
        neighbor_heard("KZ2Y", "vhf", &[]),
        neighbor_heard("N0CALL", "hf", &["RELAY"]),
        neighbor_heard("W1AW", "uhf", &["RELAY", "G4KLX-15"]),
    ]);
    let expected = concat!(
        "callsign  dev  mode digipeaters\n",
        "KZ2Y-0    ax0     *\n",
        "N0CALL-0  ax1     * RELAY-0\n",
        "W1AW-0    ???     * RELAY-0 G4KLX-15\n",
    );
    assert_eq!(lsockemud.file(b"/proc/net/ax25_route").await, expected);
}

#[tokio::test]
async fn proc_net_ax25_calls_is_the_kernels_default_policy_and_the_configured_associations() {
    let (lsockemud, _recorder) = recorded_with_users(associations()).await;
    let expected = concat!("Policy: 0\n", "  4000 KZ2X-0\n", "    17 KZ2X-3\n");
    assert_eq!(lsockemud.file(b"/proc/net/ax25_calls").await, expected);
}

#[tokio::test]
async fn while_packetd_is_out_of_reach_ax25_route_is_enetdown_and_lsockemuds_own_tables_are_served()
{
    let lsockemud = without_packetd().await;
    let answer =
        lsockemud.ask(Request::Open { path: b"/proc/net/ax25_route".to_vec() }, None).await;
    assert_eq!(Reply::read(&answer.data), Ok(failed(libc::ENETDOWN)));
    assert!(answer.attached.is_none());
    assert_eq!(lsockemud.file(b"/proc/net/ax25_calls").await, "Policy: 0\n");
    assert_eq!(lsockemud.file(b"/proc/net/ax25").await, "");
    let header = "user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n";
    assert_eq!(lsockemud.file(b"/proc/net/nr").await, header);
}

#[tokio::test]
async fn siocax25getuid_is_the_uid_associated_with_the_address_as_the_result_and_enoent_without_one()
 {
    let (lsockemud, _recorder) = recorded_with_users(associations()).await;
    let socket = lsockemud.ax25().await;
    let associated = lsockemud.call(&socket, ioctl_with(SIOCAX25GETUID, sixteen(KZ2X))).await;
    assert_eq!(associated, Reply::Done { result: 4000, data: Vec::new() });
    let other_ssid = lsockemud.call(&socket, ioctl_with(SIOCAX25GETUID, sixteen(KZ2X_1))).await;
    assert_eq!(other_ssid, failed(libc::ENOENT));
    let (datagram, _) = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await;
    let associated = lsockemud.call(&datagram, ioctl_with(SIOCAX25GETUID, sixteen(KZ2X))).await;
    assert_eq!(associated, Reply::Done { result: 4000, data: Vec::new() });
}

fn associating(call: [u8; 7], uid: Uid) -> Vec<u8> {
    let mut octets = sixteen(call);
    octets[12..].copy_from_slice(&uid.as_raw().to_ne_bytes());
    octets
}

#[tokio::test]
async fn an_association_added_through_a_socket_is_bound_and_listed_first_until_it_is_deleted() {
    let (lsockemud, recorder) = recorded_with_users(associations()).await;
    let socket = lsockemud.ax25().await;
    let added = ioctl_with(SIOCAX25ADDUID, associating(G4KLX, getuid()));
    assert_eq!(lsockemud.call(&socket, added.clone()).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, added).await, failed(libc::EEXIST));
    let on_vhf = bind(sockaddr_ax25(KZ2X_7, 1, &[KZ2X_1]));
    assert_eq!(lsockemud.call(&socket, on_vhf.clone()).await, done(&[]));
    assert_eq!(recorder.binds(), [bind_request("G4KLX", 0, &["vhf"])]);
    let uid = getuid().as_raw();
    let expected = format!("Policy: 0\n{uid:>6} G4KLX-0\n  4000 KZ2X-0\n    17 KZ2X-3\n");
    assert_eq!(lsockemud.file(b"/proc/net/ax25_calls").await, expected);

    let deleted = ioctl_with(SIOCAX25DELUID, sixteen(G4KLX));
    assert_eq!(lsockemud.call(&socket, deleted.clone()).await, done(&[]));
    assert_eq!(lsockemud.call(&socket, deleted).await, failed(libc::ENOENT));
    let expected = "Policy: 0\n  4000 KZ2X-0\n    17 KZ2X-3\n";
    assert_eq!(lsockemud.file(b"/proc/net/ax25_calls").await, expected);
    let after = lsockemud.ax25().await;
    assert_eq!(lsockemud.call(&after, on_vhf).await, done(&[]));
    let name = sockaddr_ax25(KZ2X_7_WRITTEN, 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(lsockemud.call(&after, Call::GetSockName).await, done(&name));
}

#[tokio::test]
async fn a_datagram_socket_changes_the_associations_as_a_sequenced_packet_socket_does() {
    let (lsockemud, _recorder) = recorded_with_users(associations()).await;
    let (datagram, _) = lsockemud.made(AF_AX25, SOCK_DGRAM, 0).await;
    let added = ioctl_with(SIOCAX25ADDUID, associating(G4KLX, Uid::from_raw(1_234_567)));
    assert_eq!(lsockemud.call(&datagram, added).await, done(&[]));
    let deleted = ioctl_with(SIOCAX25DELUID, sixteen(KZ2X));
    assert_eq!(lsockemud.call(&datagram, deleted).await, done(&[]));
    let blocked = ioctl_with(SIOCAX25NOUID, 1_i64.to_ne_bytes().to_vec());
    assert_eq!(lsockemud.call(&datagram, blocked).await, done(&[]));
    let expected = "Policy: 1\n1234567 G4KLX-0\n    17 KZ2X-3\n";
    assert_eq!(lsockemud.file(b"/proc/net/ax25_calls").await, expected);
}

fn ioctl_with(request: u64, argument: Vec<u8>) -> Call {
    Call::Ioctl { request, argument }
}

#[tokio::test]
async fn proc_sys_net_netrom_link_fails_count_is_the_kernels_default_with_no_setting_of_packetds() {
    let (lsockemud, _recorder) = recorded().await;
    assert_eq!(lsockemud.file(b"/proc/sys/net/netrom/link_fails_count").await, "2\n");
}

#[tokio::test]
async fn proc_sys_net_netrom_obsolescence_count_initialiser_is_the_kernels_default() {
    let (lsockemud, _recorder) = recorded().await;
    let path = b"/proc/sys/net/netrom/obsolescence_count_initialiser";
    assert_eq!(lsockemud.file(path).await, "6\n");
}

#[tokio::test]
async fn a_socket_closed_on_a_circuit_is_in_state_2_with_inode_0_until_packetd_ends_the_circuit() {
    let (lsockemud, recorder, socket) = on_a_circuit_taking_no_writes().await;
    let figures = Figures {
        round_trip: Some(Duration::from_secs(2)),
        unsent: 300,
        sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
        ..Figures::default()
    };
    recorder.figures_as(Some(figures));
    let number = cookie(&socket);
    drop(socket);
    let disconnecting = format!(
        "{number:016x} ax0 KZ2X-7 N0CALL-0,G4KLX-0 2 5 3 2 0 10 0 3 0 300 0 0 0 10 2 4 256 300 0 0\n"
    );
    lsockemud.until_file_reads(b"/proc/net/ax25", &disconnecting).await;
    assert_eq!(recorder.disconnects(0), 0);
    recorder.take_writes();
    lsockemud.until_file_reads(b"/proc/net/ax25", "").await;
    assert_eq!(recorder.disconnects(0), 1);
}

#[tokio::test]
async fn a_socket_closed_while_its_call_is_placed_has_no_line_in_proc_net_ax25() {
    let (lsockemud, recorder) = recorded().await;
    recorder.hold_calls();
    let socket = lsockemud.bound_on_vhf().await;
    assert_eq!(lsockemud.call(&socket, connect_nonblocking(to_n0call())).await, Reply::Fill);
    until(|| (recorder.connects().len() == 1).then_some(())).await;
    let live = lsockemud.table.live();
    let closing = Cookie::of(&socket).unwrap();
    drop(socket);
    lsockemud.until_file_reads(b"/proc/net/ax25", "").await;
    assert!(live.borrow().contains(&closing), "the call had already ended");
}
