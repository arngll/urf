// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use testkit::process::env_path;
use testkit::until;

const PROGRAMS: &str = "/home/ham/urf";
const OUTPUT: &str = "/tmp/urf";

#[derive(Clone)]
pub struct Guest {
    ssh_config: PathBuf,
}

impl Guest {
    pub fn reset() -> Self {
        let guest = Self { ssh_config: env_path("LINUX_VM").join("ssh_config") };
        let programs = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/linux/guest/");
        let copied = Command::new("rsync")
            .args(["-a", "--delete", "--exclude=/bin/", "-e"])
            .arg(format!("ssh -F {}", guest.ssh_config.display()))
            .arg(&programs)
            .arg(format!("axvm:{PROGRAMS}/"))
            .output()
            .expect("run rsync");
        assert!(copied.status.success(), "rsync to the guest: {}", text(&copied.stderr));
        guest.run(&format!("sudo sh {PROGRAMS}/reset.sh"));
        guest
    }

    pub fn shell(&self, command: &str) -> Output {
        Command::new("ssh")
            .arg("-F")
            .arg(&self.ssh_config)
            .args(["-o", "BatchMode=yes", "axvm", command])
            .output()
            .expect("run ssh")
    }

    pub fn run(&self, command: &str) -> String {
        let output = self.shell(command);
        assert!(
            output.status.success(),
            "{command} in the guest: {}\n{}",
            output.status,
            text(&output.stderr)
        );
        text(&output.stdout)
    }

    pub fn spawn(&self, name: &str, program: &str, args: &[&str]) -> Program {
        let args: Vec<String> = args.iter().map(|arg| quoted(arg)).collect();
        let pid = self.run(&format!(
            "sudo {PROGRAMS}/bin/{program} {} >{OUTPUT}/{name}.out 2>&1 </dev/null & echo $!",
            args.join(" ")
        ));
        let pid = pid.trim().parse().expect("the pid the guest's shell gave back");
        Program { guest: self.clone(), name: name.to_owned(), pid }
    }
}

pub struct Program {
    guest: Guest,
    name: String,
    pid: u32,
}

impl Program {
    pub fn output(&self) -> String {
        self.guest.run(&format!("cat {OUTPUT}/{}.out", self.name))
    }

    pub fn wait_for(&self, line: &str) {
        until(
            Duration::from_secs(30),
            |output| format!("{} never said {line:?}: {output:?}", self.name),
            || {
                let output = self.output();
                if output.contains(line) { Ok(()) } else { Err(output) }
            },
        );
    }

    pub fn running(&self) -> bool {
        self.guest.shell(&format!("sudo kill -0 {}", self.pid)).status.success()
    }

    pub fn exited(&self, within: Duration) -> String {
        until(
            within,
            |output| format!("{} is still running: {output:?}", self.name),
            || if self.running() { Err(self.output()) } else { Ok(()) },
        );
        self.output()
    }

    pub fn stop(&self) -> String {
        self.guest.run(&format!(
            "sudo kill {pid} 2>/dev/null; while sudo kill -0 {pid} 2>/dev/null; do sleep 0.1; done",
            pid = self.pid
        ));
        self.output()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.guest.shell(&format!("sudo kill {} 2>/dev/null", self.pid));
    }
}

fn quoted(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
