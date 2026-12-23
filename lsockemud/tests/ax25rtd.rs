// SPDX-License-Identifier: ISC

use testkit::process::env_path;
use testkit::wait::polled;

mod support;
use support::{Background, Exited, Lsockemud, PATIENCE, Unconnected};

const CONF: &str = "\
ax25-maxroutes 4096
ip-maxroutes 4096

[vhf]
ax25-learn-routes yes
ip-learn-routes no
arp-add no
";

const AX25_ROUTES: &str = "Callsign  Port   Last update         Path\n";
const NO_IP_ROUTES: &str = "IP Address      Port   Callsign  Mode Last update\n";

#[test]
#[ignore = "builds libax25 and ax25-apps: tools/interop.sh"]
fn ax25rtd_finds_an_ax25_port_and_lists_the_routes_it_hears_and_is_given() {
    let near = Lsockemud::start();
    let far = support::far_station(&near);
    let ax25_apps = env_path("AX25APPS_PREFIX");
    let (etc, var) = (ax25_apps.join("etc/ax25"), ax25_apps.join("var/ax25/ax25rtd"));
    std::fs::create_dir_all(&etc).unwrap();
    std::fs::create_dir_all(&var).unwrap();
    std::fs::write(etc.join("ax25rtd.conf"), CONF).unwrap();
    for cache in ["ax25_route", "ip_route"] {
        std::fs::write(var.join(cache), "").unwrap();
    }
    let ax25rtctl =
        |arguments: &[&str]| support::run(&near, &ax25_apps.join("sbin/ax25rtctl"), arguments);

    let ax25rtd = Background::start(&near, &ax25_apps.join("sbin/ax25rtd"), &[]);
    assert_eq!(ax25rtd.started, Exited::succeeded(""));
    let served = polled(PATIENCE, || {
        let listed = ax25rtctl(&["--list", "ip"]);
        (listed.code == Some(0)).then_some(listed)
    });
    assert_eq!(served, Some(Exited::succeeded(NO_IP_ROUTES)));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let sender = Unconnected::bind(&far, "KZ2Y").await;
        sender.send("KZ2Y", "KZ2X-1", b"hello").await;
    });
    assert_eq!(ax25rtctl(&["--add", "ax25", "KZ2Z", "ax0", "0", "KZ2W"]), Exited::succeeded(""));
    let routes = polled(PATIENCE, || {
        let Exited { stdout, .. } = ax25rtctl(&["--list", "ax25"]);
        let listed = stdout.strip_prefix(AX25_ROUTES)?;
        let mut routes: Vec<_> = listed.lines().map(str::to_owned).collect();
        routes.sort();
        (routes.len() == 2).then_some(routes)
    });
    let routes = routes.unwrap_or_else(|| panic!("it lists {:?}", ax25rtctl(&["--list", "ax25"])));
    let [heard, given] = &routes[..] else { panic!("two routes: {routes:?}") };
    assert_eq!(heard.split_whitespace().next(), Some("KZ2Y"));
    assert_eq!(given.split_whitespace().next(), Some("KZ2Z"));
    assert_eq!(given.split_whitespace().last(), Some("KZ2W"));
    assert_eq!(ax25rtctl(&["--list", "ip"]), Exited::succeeded(NO_IP_ROUTES));
    let kernel_routes = support::proc_net(&near, "ax25_route");
    let heard = kernel_routes.lines().find(|line| line.starts_with("KZ2Y"));
    assert_eq!(heard, Some("KZ2Y-0    ax0     *"));
    assert!(ax25rtd.is_running());

    assert_eq!(ax25rtctl(&["--shutdown"]), Exited::succeeded(""));
    assert_eq!(ax25rtd.stop(), "");
    assert!(!var.join("control").exists());
}
