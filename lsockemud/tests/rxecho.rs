// SPDX-License-Identifier: ISC

use testkit::process::env_path;

mod support;
use support::{Background, Exited, Lsockemud, PATIENCE, Unconnected};

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn rxecho_is_refused_the_send_of_a_frame_another_station_sent_and_goes_on_running() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let ax25_tools = env_path("AX25TOOLS_PREFIX");
    let etc_ax25 = ax25_tools.join("etc/ax25");
    std::fs::create_dir_all(&etc_ax25).unwrap();
    std::fs::write(etc_ax25.join("rxecho.conf"), "vhf hf *\n").unwrap();

    let rxecho = Background::start(&near, &ax25_tools.join("sbin/rxecho"), &["-l"]);
    assert_eq!(rxecho.started, Exited::succeeded(""));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let sender = Unconnected::bind(&far, "KZ2Y").await;
        sender.send("KZ2Y", "IDENT", b"KZ2Y on 2m").await;
    });
    rxecho.logs("syslog rxecho <3>: sendto: Cannot assign requested address", PATIENCE);
    assert!(rxecho.is_running());
    assert_eq!(
        rxecho.stop(),
        "syslog rxecho <6>: starting\n\
         syslog rxecho <3>: sendto: Cannot assign requested address\n\
         syslog rxecho <6>: terminating on SIGTERM\n"
    );
}
