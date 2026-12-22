// SPDX-License-Identifier: ISC

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::Path;

use testkit::process::env_path;
use testkit::wait::tried;
use testkit::{socket_at, write_file};

mod support;
use support::{Background, Exited, Lsockemud, PATIENCE, Unconnected};

const SENT: &[u8] =
    b"\x00\x92\x88\x8a\x9c\xa8\x40\xe0\x96\xb4\x64\xb0\x40\x40\x63\x03\xf0KZ2X-1 on 2m";
const RECEIVED: &[u8] =
    b"\x00\x92\x88\x8a\x9c\xa8\x40\xe0\x96\xb4\x64\xb2\x40\x40\x61\x03\xf0KZ2Y on 2m";

fn client(socket: &Path) -> UnixStream {
    let client = tried(PATIENCE, || UnixStream::connect(socket).map_err(|why| why.to_string()));
    let client = client.unwrap_or_else(|why| panic!("{}: {why}", socket.display()));
    client.set_read_timeout(Some(PATIENCE)).unwrap();
    client
}

fn read(mut client: &UnixStream, length: usize) -> Vec<u8> {
    let mut heard = vec![0; length];
    client.read_exact(&mut heard).unwrap();
    heard
}

#[test]
#[ignore = "builds libax25, ax25-apps and ax25-tools: tools/interop.sh"]
fn ax25mond_gives_an_rxtx_client_the_frames_sent_and_received_and_an_rx_client_those_received() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let (every, received) = (socket_at(&near.dir, "rxtx"), socket_at(&near.dir, "rx"));
    std::fs::create_dir_all(near.dir.join("etc/ax25")).unwrap();
    let conf = format!("rxtx unix:{}\nrx unix:{}\n", every.display(), received.display());
    write_file(&near.dir, "etc/ax25/ax25mond.conf", &conf);
    let ax25mond = env_path("AX25APPS_PREFIX").join("sbin/ax25mond");
    let etc = near.dir.join("etc");
    let with_its_configuration = "mount --bind \"$0\" /etc && exec \"$1\"";
    let ax25mond = Background::start_in(
        &near,
        &ax25mond,
        "unshare".as_ref(),
        &[
            "--map-root-user",
            "--mount",
            "sh",
            "-c",
            with_its_configuration,
            etc.to_str().unwrap(),
            ax25mond.to_str().unwrap(),
        ],
    );
    assert_eq!(ax25mond.started, Exited::succeeded(""));

    let (every, received) = (client(&every), client(&received));
    let beacon = support::ax25_tool(&near, "sbin/beacon", &["-f", "-s", "vhf", "KZ2X-1 on 2m"]);
    assert_eq!(beacon, Exited::succeeded(""));
    assert_eq!(read(&every, SENT.len()), SENT);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let sender = Unconnected::bind(&far, "KZ2Y").await;
        sender.send("KZ2Y", "IDENT", b"KZ2Y on 2m").await;
    });
    assert_eq!(read(&every, RECEIVED.len()), RECEIVED);
    assert_eq!(read(&received, RECEIVED.len()), RECEIVED);
    assert!(ax25mond.is_running());
}
