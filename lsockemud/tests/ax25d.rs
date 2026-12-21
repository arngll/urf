// SPDX-License-Identifier: ISC

use std::path::Path;
use std::process::{Command, Stdio};

use rustix::process::{Pid, Signal, WaitOptions};
use testkit::packetd::{Packetd, Station};
use testkit::process::env_path;
use testkit::wait::polled;
use testkit::write_file;

mod support;
use support::{Caller, PATIENCE};

#[test]
#[ignore = "builds libax25 and ax25d: tools/interop.sh"]
fn ax25d_answers_a_call_through_lsockemud_and_starts_its_service_on_the_socket() {
    let ax25_tools = env_path("AX25TOOLS_PREFIX");
    let near = support::Lsockemud::start();
    let station = Station::new("KZ2Y", &near.ether.at).port("vhf", "2m");
    let far = Packetd::start(&near.bins, &near.dir, "kz2y", &station);
    let greet = support::compiled(&near.dir, "greet", &[], &[]);
    let conf = format!("[vhf]\ndefault * * * * * * - {} {} greet\n", user(), greet.display());
    let conf = write_file(&near.dir, "ax25d.conf", &conf);

    rustix::process::set_child_subreaper(Some(rustix::process::getpid())).unwrap();
    let mut fakeroot = Command::new("fakeroot")
        .args(["--", "sh", "-c", "\"$0\" \"$@\" && exec cat"])
        .arg(ax25_tools.join("sbin/ax25d"))
        .arg("-c")
        .arg(&conf)
        .env("LD_PRELOAD", support::librax25().join("librax25.so"))
        .env(rax25_wire::SOCKET_VARIABLE, &near.socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("fakeroot starts");
    let daemon = Daemon::started();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut caller = Caller::call_until_answered(&far, "KZ2Y", "KZ2X-1").await;
        assert_eq!(caller.heard().await, &b"greetings from ax25d\r"[..]);
        caller.send(b"hello from the far station\r").await;
        assert_eq!(caller.heard().await, &b"hello from the far station\r"[..]);
        assert_eq!(caller.closed().await, b"");
    });

    drop(daemon);
    drop(fakeroot.stdin.take());
    let output = fakeroot.wait_with_output().unwrap();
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

fn user() -> String {
    let id = Command::new("id").arg("-un").output().expect("id runs");
    assert!(id.status.success(), "id -un: {}", String::from_utf8_lossy(&id.stderr));
    String::from_utf8(id.stdout).unwrap().trim_end().to_owned()
}

struct Daemon(Pid);

impl Daemon {
    fn started() -> Self {
        let ax25d = polled(PATIENCE, || children().into_iter().find(|&pid| comm(pid) == "ax25d\n"));
        Self(ax25d.expect("ax25d goes into the background"))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        rustix::process::kill_process(self.0, Signal::TERM).ok();
        rustix::process::waitpid(Some(self.0), WaitOptions::empty()).ok();
    }
}

fn children() -> Vec<Pid> {
    let tasks = std::fs::read_dir("/proc/self/task").unwrap();
    let children =
        tasks.map(|task| std::fs::read_to_string(task.unwrap().path().join("children")).unwrap());
    children
        .collect::<Vec<_>>()
        .iter()
        .flat_map(|pids| pids.split_whitespace())
        .map(|pid| Pid::from_raw(pid.parse().unwrap()).unwrap())
        .collect()
}

fn comm(pid: Pid) -> String {
    let comm = Path::new("/proc").join(pid.as_raw_nonzero().to_string()).join("comm");
    std::fs::read_to_string(comm).unwrap_or_default()
}
