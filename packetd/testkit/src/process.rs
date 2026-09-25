// SPDX-License-Identifier: MIT

//! A child process that dies with the test and keeps what it said.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};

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

/// Spawn `program` with what it logs kept in `log`, so a failure can
/// say what the program saw.  `RUST_LOG` is what `UKZA_TEST_LOG` says,
/// or ukza and ether at debug.
pub fn spawn(program: &Path, args: &[&str], log: &Path) -> ChildGuard {
    let level = std::env::var("UKZA_TEST_LOG").unwrap_or_else(|_| "ukza=debug,ether=debug".into());
    spawn_with(program, args, log, &[("RUST_LOG", &level)])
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
    let name = log.file_stem().map_or_else(
        || program.display().to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let told = Arc::new(Mutex::new(String::new()));
    let said = Arc::new(Mutex::new(String::new()));
    let readers = vec![
        collect(
            stdout,
            Arc::clone(&told),
            file.try_clone().expect("clone the log"),
        ),
        collect(stderr, Arc::clone(&said), file),
    ];
    ChildGuard {
        name,
        child: Some(child),
        told,
        said,
        readers,
        log: log.to_owned(),
    }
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
        self.told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// What it has written to stderr so far.
    pub fn said(&self) -> String {
        self.said
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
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
            if let Some((_, rest)) = text
                .lines()
                .filter_map(|line| line.split_once(what))
                .next_back()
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

    /// The address it reported binding for `service`, from a line
    /// that names the service and says `listening on`.
    ///
    /// A port the kernel hands back is free for whoever asks next, so
    /// a test that picks one and writes it into a configuration can
    /// lose it to another test in the same run.  Writing 0 and reading
    /// back what the child bound cannot race: it holds the port before
    /// it says so.
    pub fn bound(&self, service: &str, timeout: Duration) -> SocketAddr {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.output_so_far();
            if let Some(address) = text
                .lines()
                .filter(|line| {
                    let line = line.to_ascii_lowercase();
                    line.split_once("listening")
                        .is_some_and(|(named, _)| named.contains(&service.to_ascii_lowercase()))
                })
                .filter_map(|line| line.rsplit(" on ").next())
                .map(|rest| rest.split_whitespace().next().unwrap_or(rest))
                .filter_map(|token| token.parse::<SocketAddr>().ok())
                .next_back()
            {
                return address;
            }
            assert!(
                Instant::now() < deadline,
                "{} did not say what it bound for {service} within {timeout:?}; it said:\n{text}",
                self.name
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Its exit status, if it has exited.
    pub fn try_wait(&mut self) -> Option<ExitStatus> {
        self.child
            .as_mut()
            .expect("child present")
            .try_wait()
            .expect("try_wait")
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
        Output {
            status,
            stdout: self.told().into_bytes(),
            stderr: self.said().into_bytes(),
        }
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
        plain(&std::fs::read_to_string(log).unwrap_or_default())
            .contains(text)
            .then_some(())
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
    std::fs::File::create(&path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_keeps_its_streams_apart_and_its_log_whole() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("sh.log");
        let child = spawn_with(
            Path::new("sh"),
            &[
                "-c",
                "echo told; echo said >&2; echo 'x is listening on 127.0.0.1:4242 now'",
            ],
            &log,
            &[],
        );
        assert_eq!(child.name(), "sh");
        assert_eq!(
            child.bound("x", Duration::from_secs(5)),
            "127.0.0.1:4242".parse().unwrap()
        );
        assert_eq!(
            child.says("x is", Duration::from_secs(5)),
            " listening on 127.0.0.1:4242 now"
        );
        assert_eq!(child.told(), "told\nx is listening on 127.0.0.1:4242 now\n");
        // stderr has a reader of its own, which may not have taken
        // "said" by the time stdout's last line is seen.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            std::thread::sleep(Duration::from_millis(10));
            if !child.said().is_empty() || std::time::Instant::now() >= deadline {
                break;
            }
        }
        assert_eq!(child.said(), "said\n");
    }

    #[test]
    fn waiting_for_exit_gives_the_whole_output() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("sh.log");
        let child = spawn_with(
            Path::new("sh"),
            &["-c", "echo told; echo said >&2; exit 3"],
            &log,
            &[],
        );
        let output = child.wait_exit(Duration::from_secs(5));
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&output.stdout), "told\n");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "said\n");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().len(),
            "told\nsaid\n".len()
        );
    }

    #[test]
    fn the_tail_is_the_last_forty_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = write_file(
            dir.path(),
            "many.log",
            &(1..=50).map(|n| format!("line {n}\n")).collect::<String>(),
        );
        let shown = tail(&log);
        assert!(shown.starts_with("line 11\n"), "{shown}");
        assert!(shown.ends_with("line 50"), "{shown}");
    }

    #[test]
    fn plain_strips_color() {
        assert_eq!(plain("\x1b[32mINFO\x1b[0m ready"), "INFO ready");
    }
}
