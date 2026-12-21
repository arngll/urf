// SPDX-License-Identifier: ISC

use testkit::packetd::{Packetd, Station};

mod support;
use support::Caller;

#[test]
#[ignore = "builds libax25 and ax25d: tools/interop.sh"]
fn ax25d_answers_a_call_through_lsockemud_and_starts_its_service_on_the_socket() {
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let greet = support::compiled(&near.dir, "greet", &[], &[]);
    let conf =
        format!("[vhf]\ndefault * * * * * * - {} {} greet\n", support::user(), greet.display());
    let ax25d = support::Ax25d::start(&near, &conf);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut caller = Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.heard().await, &b"greetings from ax25d\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.heard().await, &b"hello from the far station\r"[..]);
        assert_eq!(caller.closed().await, b"");
    });

    let output = ax25d.stop();
    let etc_ax25 = near.libax25.join("etc/ax25");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "nrconfig: unable to open nrports file {} (No such file or directory)\n\
             rsconfig: unable to open axports file {} (No such file or directory)\n",
            etc_ax25.join("nrports").display(),
            etc_ax25.join("rsports").display()
        )
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert!(output.status.success(), "{}", output.status);
}
