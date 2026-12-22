// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use testkit::process::env_path;
use testkit::wait::polled;

mod support;
use support::{Background, Exited, Lsockemud, PATIENCE, Unconnected};

fn mheard(near: &Lsockemud) -> Exited {
    let mheard = env_path("AX25TOOLS_PREFIX").join("bin/mheard");
    support::run(near, "env".as_ref(), &["TZ=UTC", mheard.to_str().unwrap()])
}

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn mheardd_records_the_stations_heard_and_mheard_lists_them() {
    let ax25_tools = env_path("AX25TOOLS_PREFIX");
    let heard_by = ax25_tools.join("var/ax25/mheard");
    std::fs::create_dir_all(&heard_by).unwrap();
    std::fs::remove_dir_all(&heard_by).unwrap();
    std::fs::create_dir_all(&heard_by).unwrap();
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    assert_eq!(mheard(&near), Exited::failed("mheard: cannot open mheard data file\n"));

    let mheardd = Background::start(&near, &ax25_tools.join("sbin/mheardd"), &[]);
    assert_eq!(mheardd.started, Exited::succeeded(""));
    let before = Timestamp::now().as_second();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let sender = Unconnected::bind(&far, "KZ2Y").await;
        sender.send("KZ2Y", "IDENT", b"KZ2Y on 2m").await;
        sender.send("KZ2Y", "IDENT", b"KZ2Y on 2m").await;
    });

    let heading = "Callsign   Port    Packets   Last Heard\n";
    let station = "KZ2Y       vhf           2   ";
    let expected = [heading, station].concat();
    let last_heard = polled(PATIENCE, || {
        let Exited { stdout, .. } = mheard(&near);
        stdout.strip_prefix(&expected).map(str::to_owned)
    });
    let last_heard = last_heard.unwrap_or_else(|| panic!("mheard prints {:?}", mheard(&near)));
    let last_heard = format!("{} +0000", last_heard.trim_end());
    let last_heard = Timestamp::strptime("%Y-%m-%d %H:%M:%S %z", last_heard).unwrap().as_second();
    assert!((before..=Timestamp::now().as_second()).contains(&last_heard), "{last_heard}");
    assert!(mheardd.is_running());
}
