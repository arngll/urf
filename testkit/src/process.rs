// SPDX-License-Identifier: ISC

//! A child process that dies with the test and keeps what it said.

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

/// What one of the child's streams has said so far.
type Said = Arc<Mutex<String>>;

/// A spawned child that is killed on drop, so a failing assertion
/// never leaks a live process.
///
/// Both of its streams are read as it runs: kept apart, so a test can
/// ask what went to stdout and what to stderr, and written together
/// to the log file it was spawned with, so a failure can show the run
/// in order.  Waiting for it to exit joins the readers, so what it
/// said last is there when the wait returns.
pub struct ChildGuard {
    name: String,
    child: Option<Child>,
    told: Said,
    said: Said,
    readers: Vec<JoinHandle<()>>,
    log: PathBuf,
}

/// The path the environment variable `var` names.
///
/// The tests that need one are `#[ignore]`d, so reaching here means
/// somebody asked for them to run: a missing or unbuilt one is then a
/// failure to report rather than a reason to do nothing quietly.  A
/// test that decides for itself not to run still reports that it
/// passed, which is how the whole suite went unrun and a broken test
/// in it unnoticed (usrv-861).
pub fn env_path(var: &str) -> PathBuf {
    PathBuf::from(
        std::env::var_os(var)
            .unwrap_or_else(|| panic!("{var} is not set; run these through tools/interop.sh")),
    )
}

/// Spawn `program` with what it logs kept in `log`, so a failure can
/// say what the program saw.  `RUST_LOG` is what `PACKETD_TEST_LOG` says,
/// or packetd and ether at debug.
pub fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    spawn_with(program, args, log, &[("RUST_LOG", &level())])
}

pub(crate) fn level() -> String {
    std::env::var("PACKETD_TEST_LOG").unwrap_or_else(|_| "packetd=debug,ether=debug".into())
}

/// [`spawn`], with these environment variables instead.
pub fn spawn_with(program: &Path, args: &[&str], log: &Path, env: &[(&str, &str)]) -> ChildGuard {
    let file =
        std::fs::File::create(log).unwrap_or_else(|e| panic!("create {}: {e}", log.display()));
    let mut child = Command::new(program)
        .args(args)
        .envs(env.iter().copied())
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

/// A port the kernel hands back is free for whoever asks next, so
/// a test that picks one and writes it into a configuration can
/// lose it to another test in the same run.  Writing 0 and reading
/// back what the child bound cannot race: it holds the port before
/// it says so.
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
    /// The name the log file gives it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its process id.
    pub fn id(&self) -> u32 {
        self.child.as_ref().expect("child present").id()
    }

    /// Where it logs.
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

    /// The last lines it wrote, for a failure to show.
    pub fn tail(&self) -> String {
        last_lines(&self.output_so_far())
    }

    /// Wait for a line holding `what` on either stream, and give back
    /// the rest of that line.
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

    /// The address it reported binding for `service`, from the port
    /// file it was told to write.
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

    /// Wait for exit, joining the readers so the output is whole;
    /// kills the child on timeout.
    pub fn wait_exit(mut self, timeout: Duration) -> Output {
        let mut child = self.child.take().expect("child present");
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait().expect("try_wait") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    child.kill().ok();
                    child.wait().ok();
                    for reader in self.readers.drain(..) {
                        reader.join().ok();
                    }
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
        for reader in self.readers.drain(..) {
            reader.join().ok();
        }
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

/// The last lines of a log file, for a failure to show.
pub fn tail(log: &Path) -> String {
    last_lines(&std::fs::read_to_string(log).unwrap_or_default())
}

/// Whether `log` says `text` within `timeout`, read without its
/// color codes: a line that follows an event is not on disk the
/// instant the event is.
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

/// Write `contents` to `name` under `dir`, and say where.
pub fn write_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::File::create(&path).unwrap().write_all(contents.as_bytes()).unwrap();
    path
}

#[cfg(test)]
mod tests;
