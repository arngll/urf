// SPDX-License-Identifier: ISC

//! A child process that is killed when the test ends and whose output is
//! kept.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use camino::Utf8PathBuf;
use rustix::process::{Pid, Signal, kill_process};
use urf::port_file::Listeners;

/// The text that one of the child's streams has produced so far.
type Said = Arc<Mutex<String>>;

/// A spawned child that is killed on drop, so a failing assertion never
/// leaks a live process.
///
/// Both of its streams are read as it runs.  They are kept apart, so that
/// a test can ask what went to stdout and what to stderr, and are also
/// written together to the log file, so that a failure can show the run
/// in order.  Waiting for the child to exit joins the reader threads, so
/// the last of its output is there when the wait returns.
pub struct ChildGuard {
    name: String,
    child: Option<Child>,
    told: Said,
    said: Said,
    readers: Vec<JoinHandle<()>>,
    log: PathBuf,
}

/// The path in the environment variable `var`.
///
/// The tests that need one of these paths run only when asked for, so if
/// we get here somebody asked for them to run, and a missing variable is
/// a failure to report.  If the test skipped itself instead, it would be
/// reported as passed, and nobody would notice that it had not run.
pub fn env_path(var: &str) -> PathBuf {
    PathBuf::from(
        std::env::var_os(var)
            .unwrap_or_else(|| panic!("{var} is not set; run these through tools/interop.sh")),
    )
}

/// Spawn `program` with its output kept in `log`, so that a failure can
/// show it.  `RUST_LOG` is set from `PACKETD_TEST_LOG`, or to debug for
/// packetd and ether if that is not set.
pub fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    spawn_with(program, args, log, &[("RUST_LOG", &level())])
}

pub(crate) fn level() -> String {
    std::env::var("PACKETD_TEST_LOG").unwrap_or_else(|_| "packetd=debug,ether=debug".into())
}

/// Like [`spawn`], but sets the variables in `env` instead of `RUST_LOG`.
pub fn spawn_with(program: &Path, args: &[&str], log: &Path, env: &[(&str, &str)]) -> ChildGuard {
    let mut command = Command::new(program);
    command.args(args).envs(env.iter().copied());
    spawn_command(command, log)
}

pub fn spawn_command(mut command: Command, log: &Path) -> ChildGuard {
    let program = PathBuf::from(command.get_program());
    let file =
        std::fs::File::create(log).unwrap_or_else(|e| panic!("create {}: {e}", log.display()));
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {}: {e}", program.display()));
    let name = log
        .file_stem()
        .map_or_else(|| program.display().to_string(), |stem| stem.to_string_lossy().into_owned());
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let told = Arc::new(Mutex::new(String::new()));
    let said = Arc::new(Mutex::new(String::new()));
    let readers = vec![
        collect(stdout, Arc::clone(&told), file.try_clone().expect("clone the log")),
        collect(stderr, Arc::clone(&said), file),
    ];
    ChildGuard { name, child: Some(child), told, said, readers, log: log.to_owned() }
}

/// Spawn `program` with a `--port-file` argument, so that
/// [`ChildGuard::bound`] can read which ports it bound.
///
/// A test could instead ask the kernel for a free port and write it into
/// a configuration, but the port is free again until the child binds it,
/// and another test in the same run can take it.  There is no such race
/// when the child binds port 0 and reports the port it already holds.
pub fn spawn_publishing(
    program: &Path,
    args: &[&str],
    log: &Path,
    env: &[(&str, &str)],
) -> ChildGuard {
    let ports = port_file_beside(log);
    match std::fs::remove_file(&ports) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => panic!("remove {ports}: {e}"),
        _ => {}
    }
    let args = [args, &["--port-file", ports.as_str()]].concat();
    spawn_with(program, &args, log, env)
}

fn port_file_beside(log: &Path) -> Utf8PathBuf {
    Utf8PathBuf::from_path_buf(log.with_extension("ports")).expect("a path in UTF-8")
}

fn collect(
    mut pipe: impl Read + Send + 'static,
    into: Said,
    mut log: std::fs::File,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                return;
            }
            let _ = log.write_all(&chunk[..n]);
            into.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_str(&String::from_utf8_lossy(&chunk[..n]));
        }
    })
}

impl ChildGuard {
    /// The child's name, which is the log file's name without its
    /// extension.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its process id.
    pub fn id(&self) -> u32 {
        self.child.as_ref().expect("child present").id()
    }

    /// The path of its log file.
    pub fn log(&self) -> &Path {
        &self.log
    }

    /// What it has written to stdout so far.
    pub fn told(&self) -> String {
        self.told.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// What it has written to stderr so far.
    pub fn said(&self) -> String {
        self.said.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Everything it has written so far, stdout then stderr.
    pub fn output_so_far(&self) -> String {
        self.told() + &self.said()
    }

    /// The last lines it wrote, to show in a failure.
    pub fn tail(&self) -> String {
        last_lines(&self.output_so_far())
    }

    /// Wait for a line containing `what` on either stream, and return the
    /// rest of that line.
    pub fn says(&self, what: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.output_so_far();
            if let Some((_, rest)) =
                text.lines().filter_map(|line| line.split_once(what)).next_back()
            {
                return rest.to_owned();
            }
            assert!(
                Instant::now() < deadline,
                "{} never said {what:?} within {timeout:?}; it said:\n{text}",
                self.name
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn comes_up(&mut self, saying: &str) {
        loop {
            let ended = self.try_wait();
            if ended.is_some() {
                self.read_to_the_end();
            }
            let text = self.output_so_far();
            if text.contains(saying) {
                return;
            }
            if let Some(status) = ended {
                panic!("{} ended ({status}) before it said {saying:?}:\n{text}", self.name);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn read_to_the_end(&mut self) {
        for reader in self.readers.drain(..) {
            reader.join().ok();
        }
    }

    /// The address it bound for `service`, read from the port file that
    /// it was told to write.
    pub fn bound(&mut self, service: &str, timeout: Duration) -> SocketAddr {
        let path = port_file_beside(&self.log);
        let published = port_file::wait_for_blocking::<Listeners>(
            &path,
            || Ok(self.try_wait()),
            port_file::PollInterval(Duration::from_millis(20)),
            port_file::Timeout(timeout),
        );
        let listeners = published.unwrap_or_else(|e| {
            let text = self.output_so_far();
            panic!(
                "{} did not publish what it bound for {service}: {e}; it said:\n{text}",
                self.name
            )
        });
        listeners
            .at(service)
            .unwrap_or_else(|| panic!("{} bound no {service}; it bound {listeners}", self.name))
    }

    /// Its exit status, if it has exited.
    pub fn try_wait(&mut self) -> Option<ExitStatus> {
        self.child.as_mut().expect("child present").try_wait().expect("try_wait")
    }

    /// Ask it to stop, as a service manager does.
    pub fn sigterm(&self) {
        let child = self.child.as_ref().expect("child present");
        kill_process(Pid::from_child(child), Signal::TERM)
            .unwrap_or_else(|e| panic!("SIGTERM to {}: {e}", self.name));
    }

    /// Wait for the child to exit and return its complete output.  If
    /// `timeout` passes first, kill the child and panic.
    pub fn wait_exit(mut self, timeout: Duration) -> Output {
        let mut child = self.child.take().expect("child present");
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    child.kill().ok();
                    child.wait().ok();
                    self.read_to_the_end();
                    panic!(
                        "{} did not exit within {timeout:?}; stdout: {} stderr: {}",
                        self.name,
                        self.told(),
                        self.said()
                    );
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        self.read_to_the_end();
        Output { status, stdout: self.told().into_bytes(), stderr: self.said().into_bytes() }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(40);
    lines[from..].join("\n")
}

/// The last lines of a log file, to show in a failure.
pub fn tail(log: &Path) -> String {
    last_lines(&std::fs::read_to_string(log).unwrap_or_default())
}

/// Whether `text` appears in `log` within `timeout`, ignoring color
/// codes.  This polls because a line may reach the file some time after
/// the event that it reports.
pub fn log_says(log: &Path, text: &str, timeout: Duration) -> bool {
    crate::wait::polled(timeout, || {
        plain(&std::fs::read_to_string(log).unwrap_or_default()).contains(text).then_some(())
    })
    .is_some()
}

/// A log's text without the color codes the daemon writes.
pub fn plain(text: &str) -> String {
    anstream::adapter::strip_str(text).to_string()
}

/// Write `contents` to `name` under `dir`, and return the path.
pub fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

#[cfg(test)]
mod tests;
