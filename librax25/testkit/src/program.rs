// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use crate::socket::PATIENCE;

const POLL: Duration = Duration::from_millis(1);

pub const INCLUDE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../include");
const TEST_INCLUDE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/include");
const CONFIG_DIRECTORY: &str = "RAX25_CONFIG_DIRECTORY";

pub const FORTIFIED: [&str; 2] = ["-O2", "-D_FORTIFY_SOURCE=2"];

#[derive(Debug, Clone, Copy)]
pub enum Linking {
    NotLinked,
    Linked,
    Preloaded,
    Static,
}

pub struct Sources {
    pub directory: &'static str,
    pub target_tmpdir: &'static str,
}

pub struct Program {
    _directory: TempDir,
    executable: PathBuf,
    preload: Option<PathBuf>,
}

pub struct Running {
    child: Child,
    stdout: BufReader<ChildStdout>,
    printed: String,
}

pub fn library(target_tmpdir: &Path) -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| testkit_cargo::build(target_tmpdir, &["--package", "librax25", "--lib"]))
}

pub fn compile(source: &Path, executable: &Path, arguments: &[OsString]) {
    let output = Command::new("cc")
        .args([
            "-std=c11",
            "-D_GNU_SOURCE",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
            TEST_INCLUDE,
            "-o",
        ])
        .arg(executable)
        .arg(source)
        .args(arguments)
        .output()
        .expect("cc runs");
    assert!(
        output.status.success(),
        "cc {} {arguments:?}: {}",
        source.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn dynamic(directory: &Path, library: &str) -> [OsString; 3] {
    let mut search = OsString::from("-L");
    search.push(directory);
    let mut run_path = OsString::from("-Wl,-rpath,");
    run_path.push(directory);
    [search, format!("-l{library}").into(), run_path]
}

pub fn dynamic_entries(file: &Path, tag: &str) -> Vec<String> {
    let output = Command::new("readelf")
        .args(["--dynamic", "--wide"])
        .arg(file)
        .env("LC_ALL", "C")
        .output()
        .expect("readelf runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| line.contains(tag))
        .map(|line| {
            let (_, name) = line.split_once('[').unwrap();
            name.trim_end().trim_end_matches(']').to_owned()
        })
        .collect()
}

pub fn ax25_libraries_needed(program: &Path) -> Vec<String> {
    let mut needed = dynamic_entries(program, "(NEEDED)");
    needed.retain(|name| name.contains("ax25"));
    needed
}

impl Sources {
    pub fn build(&self, source: &str, linking: Linking) -> Program {
        self.build_with(source, linking, &[])
    }

    pub fn build_with(&self, source: &str, linking: Linking, flags: &[&str]) -> Program {
        let library = library(Path::new(self.target_tmpdir));
        let directory = tempfile::tempdir_in(self.target_tmpdir).unwrap();
        let executable = directory.path().join(source.trim_end_matches(".c"));
        let mut arguments: Vec<OsString> = vec!["-I".into(), INCLUDE.into()];
        arguments.extend(flags.iter().map(OsString::from));
        match linking {
            Linking::NotLinked | Linking::Preloaded => {}
            Linking::Linked => arguments.extend(dynamic(library, "rax25")),
            Linking::Static => {
                arguments.extend(["-static".into(), library.join("librax25.a").into()]);
            }
        }
        compile(&Path::new(self.directory).join(source), &executable, &arguments);
        let preload = match linking {
            Linking::Preloaded => Some(library.join("librax25.so")),
            Linking::NotLinked | Linking::Linked | Linking::Static => None,
        };
        Program { _directory: directory, executable, preload }
    }
}

impl Program {
    #[must_use]
    pub fn setgid(self) -> Self {
        let group = supplementary_group().expect("the test's user belongs to a second group");
        std::os::unix::fs::chown(&self.executable, None, Some(group)).unwrap();
        let mode = std::fs::Permissions::from_mode(0o2755);
        std::fs::set_permissions(&self.executable, mode).unwrap();
        self
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn start(&self, service: &Path, arguments: &[&Path]) -> Running {
        self.spawn(Command::new(&self.executable).args(arguments), service)
    }

    pub fn start_with_ports(&self, service: &Path, file: &Path) -> Running {
        let mut command = Command::new(&self.executable);
        self.spawn(command.arg(file).env(CONFIG_DIRECTORY, file.parent().unwrap()), service)
    }

    fn spawn(&self, command: &mut Command, service: &Path) -> Running {
        command.env(rax25_wire::SOCKET_VARIABLE, service).env_remove("LD_PRELOAD");
        if let Some(library) = &self.preload {
            command.env("LD_PRELOAD", library);
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().expect("the program starts");
        let stdout = BufReader::new(child.stdout.take().expect("the program's output"));
        Running { child, stdout, printed: String::new() }
    }
}

fn supplementary_group() -> Option<u32> {
    let mut groups = [0; 64];
    // SAFETY: `groups` is a local array, and we pass its own length, so
    // `getgroups` writes no further than its end.
    let count = unsafe { libc::getgroups(groups.len() as libc::c_int, groups.as_mut_ptr()) };
    // SAFETY: `getgid` takes no arguments and cannot fail.
    let real = unsafe { libc::getgid() };
    groups[..usize::try_from(count).ok()?].iter().copied().find(|&group| group != real)
}

impl Running {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn signal(&self, signal: libc::c_int) {
        let pid = libc::pid_t::try_from(self.child.id()).unwrap();
        // SAFETY: `kill` takes two integers and no pointer. We have not waited
        // for the child in `self.child` when this is called, so `pid` still
        // names it.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0, "kill {pid}");
    }

    pub fn signal_asleep(&self, signal: libc::c_int) {
        self.until_asleep();
        self.signal(signal);
    }

    fn until_asleep(&self) {
        let stat = format!("/proc/{}/stat", self.id());
        let deadline = Instant::now() + PATIENCE;
        while !std::fs::read_to_string(&stat).unwrap().contains(") S ") {
            assert!(Instant::now() < deadline, "the program never waited");
            thread::sleep(POLL);
        }
    }

    pub fn stopped(&self) {
        self.signal(libc::SIGSTOP);
        let pid = libc::pid_t::try_from(self.id()).unwrap();
        let mut status = 0;
        // SAFETY: `status` is a local `c_int`, which `waitpid` may write.
        let waited = unsafe { libc::waitpid(pid, &raw mut status, libc::WUNTRACED) };
        assert!(waited == pid && libc::WIFSTOPPED(status), "waitpid: {waited}, status {status:#x}");
    }

    pub fn printed(&mut self, expected: &str) {
        for _ in self.printed.lines().count()..expected.lines().count() {
            self.stdout.read_line(&mut self.printed).unwrap();
        }
        assert_eq!(self.printed, expected);
    }

    pub fn output(mut self) -> String {
        self.stdout.read_to_string(&mut self.printed).unwrap();
        let output = self.child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        self.printed
    }

    pub fn killed_by(mut self, signal: libc::c_int) -> String {
        self.stdout.read_to_string(&mut self.printed).unwrap();
        let status = self.child.wait().unwrap();
        assert_eq!(status.signal(), Some(signal), "{status}");
        self.printed
    }

    pub fn aborted(mut self) -> String {
        self.stdout.read_to_string(&mut self.printed).unwrap();
        let output = self.child.wait_with_output().unwrap();
        assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{}", output.status);
        assert_eq!(self.printed, "");
        String::from_utf8(output.stderr).unwrap()
    }
}
