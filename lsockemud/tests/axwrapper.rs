// SPDX-License-Identifier: ISC

use testkit::process::env_path;
use testkit::write_file;

mod support;
use support::{Ax25d, Caller, Lsockemud};

const GREET: &str = "\
echo welcome
read line
echo \"$line\"
";

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axwrapper_under_ax25d_turns_a_shell_scripts_line_feeds_into_carriage_returns_and_back() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let greet = write_file(&near.dir, "greet.sh", GREET);
    let axwrapper = env_path("AX25TOOLS_PREFIX").join("sbin/axwrapper");
    let command = format!("{} axwrapper /bin/sh sh {}", axwrapper.display(), greet.display());
    let ax25d = Ax25d::serving(&near, &command);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut caller = Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.heard().await, &b"welcome\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.heard().await, &b"hello from the far station\r"[..]);
        assert_eq!(caller.closed().await, b"");
    });
    ax25d.stop();
}
