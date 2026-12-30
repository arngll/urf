// SPDX-License-Identifier: ISC

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use testkit::process::{env_path, spawn_with};
use testkit::{ChildGuard, free_ports, until};

mod ldd;

const PROGRAMS: &str = "/home/ham/urf";
const OUTPUT: &str = "/tmp/urf";
const SSH_OPTIONS: [&str; 4] =
    ["BatchMode=yes", "ConnectTimeout=5", "ServerAliveInterval=5", "ServerAliveCountMax=6"];
const SSH_FAILED: i32 = 255;
const REFUSAL_COMES_WITHIN: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Guest {
    ssh_config: PathBuf,
}

impl Guest {
    pub fn reset() -> Self {
        let guest = Self { ssh_config: env_path("LINUX_VM").join("ssh_config") };
        let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/guest/files/");
        guest.rsync(&["-a", "--delete", "--exclude=/bin/"], &[&files], PROGRAMS);
        guest.script("reset.sh", &[]);
        guest
    }

    fn rsync(&self, options: &[&str], sources: &[&Path], into: &str) {
        let copied = Command::new("rsync")
            .args(options)
            .arg("-e")
            .arg(format!("ssh -F {} -o {}", self.ssh_config.display(), SSH_OPTIONS.join(" -o ")))
            .args(sources)
            .arg(format!("axvm:{into}/"))
            .output()
            .expect("run rsync");
        assert!(copied.status.success(), "rsync to the guest: {}", text(&copied.stderr));
    }

    fn ssh_command(&self) -> Command {
        let mut ssh = Command::new("ssh");
        ssh.args(self.ssh_options());
        ssh
    }

    fn ssh_options(&self) -> Vec<&str> {
        let config = self.ssh_config.to_str().expect("a path in UTF-8");
        let options = SSH_OPTIONS.iter().flat_map(|option| ["-o", *option]);
        ["-F", config].into_iter().chain(options).collect()
    }

    fn ssh(&self, command: &str) -> Output {
        self.ssh_command().args(["axvm", command]).output().expect("run ssh")
    }

    pub fn shell(&self, command: &str) -> Output {
        let output = self.ssh(command);
        assert!(
            output.status.code().is_some_and(|code| code != SSH_FAILED),
            "ssh to the guest for {command}: {}\n{}",
            output.status,
            text(&output.stderr)
        );
        output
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

    pub fn script(&self, name: &str, args: &[&str]) -> String {
        self.run(&format!("sudo sh {PROGRAMS}/{name} {}", all_quoted(args)))
    }

    pub fn write_file(&self, name: &str, contents: &str) -> String {
        let path = format!("{OUTPUT}/{name}");
        let mut ssh = self
            .ssh_command()
            .args(["axvm", &format!("cat >{path}")])
            .stdin(Stdio::piped())
            .spawn()
            .expect("run ssh");
        let mut stdin = ssh.stdin.take().expect("stdin is piped");
        stdin.write_all(contents.as_bytes()).expect("ssh takes the file");
        drop(stdin);
        let status = ssh.wait().expect("ssh exits");
        assert!(status.success(), "writing {path} in the guest: {status}");
        path
    }

    pub fn install(&self, program: &Path) -> Vec<String> {
        let listed = Command::new("ldd").arg(program).output().expect("run ldd");
        assert!(
            listed.status.success(),
            "ldd {}: {}\n{}",
            program.display(),
            listed.status,
            text(&listed.stderr)
        );
        let linked = ldd::linked(&text(&listed.stdout))
            .unwrap_or_else(|e| panic!("{}: {e}", program.display()));

        let name = file_name(program);
        let loader = file_name(&linked.loader);
        let dir = format!("{PROGRAMS}/bin/{name}");
        let mut files = vec![program, &linked.loader];
        files.extend(linked.libraries.iter().map(PathBuf::as_path));
        self.rsync(&["-Lpt", "--rsync-path=sudo rsync"], &files, &dir);
        vec![
            format!("{dir}/{loader}"),
            "--library-path".to_owned(),
            dir.clone(),
            format!("{dir}/{name}"),
        ]
    }

    pub fn forward_socket(&self, remote: &str, local: &Path, log: &Path) -> ChildGuard {
        self.forward(&format!("{}:{remote}", local.display()), log, || {
            let stream = UnixStream::connect(local).map_err(|e| e.to_string())?;
            stream.set_read_timeout(Some(REFUSAL_COMES_WITHIN)).map_err(|e| e.to_string())?;
            stays_open(stream)
        })
    }

    pub fn forward_port(&self, remote: u16, log: &Path) -> (ChildGuard, SocketAddr) {
        let [port] = free_ports();
        let local = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let ssh = self.forward(&format!("{local}:127.0.0.1:{remote}"), log, || {
            let stream = TcpStream::connect(local).map_err(|e| e.to_string())?;
            stream.set_read_timeout(Some(REFUSAL_COMES_WITHIN)).map_err(|e| e.to_string())?;
            stays_open(stream)
        });
        (ssh, local)
    }

    fn forward(
        &self,
        ends: &str,
        log: &Path,
        usable: impl Fn() -> Result<(), String>,
    ) -> ChildGuard {
        let mut args = self.ssh_options();
        args.extend(["-N", "-o", "ExitOnForwardFailure=yes", "-L", ends, "axvm"]);
        let mut ssh = spawn_with(Path::new("ssh"), &args, log, &[]);
        until(
            Duration::from_secs(20),
            |e| format!("ssh -L {ends} is not usable: {e}"),
            || {
                if let Some(status) = ssh.try_wait() {
                    panic!("ssh -L {ends} ended: {status}\n{}", ssh.tail());
                }
                usable()
            },
        );
        ssh
    }

    pub fn spawn(&self, name: &str, program: &str, args: &[&str]) -> Program {
        let program = format!("{PROGRAMS}/bin/{program}");
        let command: Vec<&str> =
            [program.as_str()].into_iter().chain(args.iter().copied()).collect();
        self.start(name, &command)
    }

    pub fn start_script(&self, name: &str, script: &str, args: &[&str]) -> Program {
        let script = format!("{PROGRAMS}/{script}");
        let command: Vec<&str> =
            ["sh", script.as_str()].into_iter().chain(args.iter().copied()).collect();
        self.start(name, &command)
    }

    pub fn start(&self, name: &str, command: &[&str]) -> Program {
        let pid = self.run(&format!(
            "sudo {} >{OUTPUT}/{name}.out 2>&1 </dev/null & echo $!",
            all_quoted(command)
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
            "sudo kill {pid} 2>/dev/null; for _ in $(seq 1 100); do \
             sudo kill -0 {pid} 2>/dev/null || exit 0; sleep 0.1; done; \
             echo process {pid} is still running >&2; exit 1",
            pid = self.pid
        ));
        self.output()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.guest.ssh(&format!("sudo kill {} 2>/dev/null", self.pid));
    }
}

fn stays_open(mut stream: impl Read) -> Result<(), String> {
    match stream.read(&mut [0]) {
        Ok(0) => Err("the guest refused the connection".to_owned()),
        Ok(_) => Ok(()),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|name| name.to_str()).expect("a file's name in UTF-8")
}

fn quoted(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

fn all_quoted(args: &[&str]) -> String {
    let args: Vec<String> = args.iter().map(|arg| quoted(arg)).collect();
    args.join(" ")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
