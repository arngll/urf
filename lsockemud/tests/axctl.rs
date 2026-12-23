// SPDX-License-Identifier: ISC

use std::process::{Child, Command, Stdio};

use testkit::packetd::Packetd;
use testkit::process::env_path;
use testkit::wait::polled;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use urf::types::station;

mod support;
use support::{Echoed, Exited, Listener, Lsockemud, PATIENCE};

struct Connected {
    near: Lsockemud,
    _far: Packetd,
    runtime: Runtime,
    echoed: JoinHandle<Echoed<station::Id>>,
    call: Child,
}

impl Connected {
    fn start() -> Self {
        let near = Lsockemud::start();
        let far = support::far_station(&near);
        let runtime = Runtime::new().unwrap();
        let echo = runtime.block_on(Listener::ax25(&far.sessions.url(), "KZ2Y"));
        let echoed = runtime.spawn(async move {
            let Echoed { caller, heard } = echo.echo().await;
            Echoed { caller: caller.remote, heard }
        });
        let call = Command::new(env_path("AX25APPS_PREFIX").join("bin/call"))
            .args(["-r", "-S", "vhf", "KZ2Y"])
            .env("LD_PRELOAD", support::librax25().join("librax25.so"))
            .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("call starts");
        let connected = Self { near, _far: far, runtime, echoed, call };
        polled(PATIENCE, || {
            let shown = connected.shown();
            shown.starts_with("ax0 KZ2X-1 KZ2Y-0 3 ").then_some(())
        })
        .expect("the call connects");
        connected
    }

    fn axctl(&self, arguments: &[&str]) -> Exited {
        let connection = ["vhf", "KZ2Y", "KZ2X-1"];
        support::ax25_tool(&self.near, "sbin/axctl", &[&connection[..], arguments].concat())
    }

    fn shown(&self) -> String {
        let sockets = support::proc_net(&self.near, "ax25");
        let Some((_, after_the_address)) = sockets.trim_end().split_once(' ') else {
            return sockets;
        };
        after_the_address.rsplit_once(' ').unwrap().0.to_owned()
    }
}

#[test]
#[ignore = "builds libax25, call and ax25-tools: tools/interop.sh"]
fn axctl_sets_the_timers_and_retries_of_a_live_connection() {
    let connected = Connected::start();
    assert_eq!(connected.shown(), "ax0 KZ2X-1 KZ2Y-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 2 255 0 0");
    for setting in [["t1", "5"], ["t2", "1"], ["t3", "200"], ["idle", "10"], ["n2", "7"]] {
        assert_eq!(connected.axctl(&setting), Exited::succeeded(""), "{setting:?}");
    }
    assert_eq!(connected.shown(), "ax0 KZ2X-1 KZ2Y-0 3 0 0 0 0 5 0 1 0 200 0 10 0 7 2 2 255 0 0");
}

#[test]
#[ignore = "builds libax25, call and ax25-tools: tools/interop.sh"]
fn axctl_window_and_paclen_show_in_proc_net_ax25_as_the_kernel_showed_them() {
    let connected = Connected::start();
    assert_eq!(connected.axctl(&["window", "3"]), Exited::succeeded(""));
    assert_eq!(connected.axctl(&["paclen", "100"]), Exited::succeeded(""));
    assert_eq!(connected.shown(), "ax0 KZ2X-1 KZ2Y-0 3 0 0 0 0 10 0 3 0 300 0 0 0 10 5 3 100 0 0");
}

#[test]
#[ignore = "builds libax25, call and ax25-tools: tools/interop.sh"]
fn axctl_kill_ends_a_live_connection_and_a_second_finds_none() {
    let connected = Connected::start();
    assert_eq!(connected.axctl(&["-kill"]), Exited::succeeded(""));
    assert_eq!(
        connected.axctl(&["-kill"]),
        Exited::failed("axctl: SIOCAX25CTLCON: Transport endpoint is not connected\n")
    );
    let Connected { near, runtime, echoed, call, .. } = connected;
    let far = runtime.block_on(async {
        timeout(PATIENCE, echoed).await.expect("the far station's circuit closes").unwrap()
    });
    assert_eq!(far.caller, station::Id::try_from("KZ2X-1").unwrap());
    assert_eq!(far.heard, [&b""[..]; 0]);
    let call = Exited::from(call.wait_with_output().unwrap());
    assert_eq!(call, Exited::succeeded(""));
    assert_eq!(support::proc_net(&near, "ax25"), "");
}
