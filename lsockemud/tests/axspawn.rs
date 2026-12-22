// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt;

use testkit::process::env_path;
use testkit::write_file;

mod support;
use support::{Ax25d, Caller, Lsockemud};

const GUESTS_ONLY: &str = "create no\nguest nobody\nassociate no\n";
const NO_PASSWORDS_IN_HOMES: &str = "systempasswordonly\n";

#[test]
#[ignore = "builds libax25 and ax25-tools: tools/interop.sh"]
fn axspawn_under_ax25d_logs_its_caller_in_as_a_guest_as_far_as_login_which_wants_a_real_root() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let ax25_tools = env_path("AX25TOOLS_PREFIX");
    let etc_ax25 = ax25_tools.join("etc/ax25");
    std::fs::create_dir_all(&etc_ax25).unwrap();
    write_file(&etc_ax25, "axspawn.conf", GUESTS_ONLY);
    let bcpasswd = write_file(&etc_ax25, "bcpasswd", NO_PASSWORDS_IN_HOMES);
    std::fs::set_permissions(bcpasswd, PermissionsExt::from_mode(0o640)).unwrap();
    let script = format!(
        "export PATH=/usr/bin:/bin\n\
         exec fakeroot -- sh -c 'LD_PRELOAD=$LD_PRELOAD:{} {}={} exec {}'\n",
        support::librax25().join("librax25.so").display(),
        rax25_wire::SOCKET_VARIABLE,
        near.socket.display(),
        ax25_tools.join("sbin/axspawn").display()
    );
    let script = write_file(&near.dir, "axspawn.sh", &script);
    let conf = format!("[vhf]\ndefault * * * * * * - root /bin/sh sh {}\n", script.display());
    let ax25d = Ax25d::start(&near, &conf);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let heard = runtime.block_on(async {
        Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await.closed().await
    });
    assert_eq!(String::from_utf8(heard).unwrap(), "login: -h is for superuser only\r");
    ax25d.stop();
}
