// SPDX-License-Identifier: ISC

//! Spawn mode: run an external command as a session mode.
//!
//! Spawns a child process with piped stdin/stdout, bridging IO
//! through the session's [`Tty`](urf::tty::Tty).  The child
//! receives caller identity via environment variables.
//!
//! The session remains in cooked mode: the TTY handles line editing
//! and echo on the transport side.  The child reads complete lines
//! from stdin and writes output to stdout.

use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use std::sync::Arc;

use super::{Leave, Mode};
use crate::session::State;
use async_trait::async_trait;
use urf::config::services::SpawnServiceConfig;
use urf::tty::Tty;

const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Session mode that runs an external command.
///
/// Ephemeral: created fresh for each invocation, never cached.
pub(crate) struct SpawnMode {
    service: Arc<SpawnServiceConfig>,
}

impl SpawnMode {
    /// Create a new spawn mode for the given service.
    pub(crate) fn new(service: Arc<SpawnServiceConfig>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl Mode for SpawnMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let mut command = Command::new(self.service.program.as_path());
        command.args(&self.service.args);
        for (name, value) in state.environment() {
            command.env(name, value);
        }
        let mut child = match command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                let _ = tty.send(&format!("Failed to spawn {}: {e}\n", self.service.program)).await;
                return Some(Leave::Back);
            }
        };

        // Option so we can drop stdin to signal EOF to the child
        // while continuing to drain its stdout.
        let mut child_stdin = child.stdin.take();
        let child_stdout = child.stdout.take().expect("piped");
        let mut stdout_lines = BufReader::new(child_stdout).lines();
        let mut gone = false;

        loop {
            tokio::select! {
                biased;

                () = tokio::time::sleep(EXIT_GRACE), if gone => break,

                // Child stdout → session output.
                line = stdout_lines.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            if tty.send(&format!("{line}\n")).await.is_err() {
                                break;
                            }
                        }
                        Ok(None) | Err(_) => break,
                    }
                }

                // Session input → child stdin.
                // Guard: only poll when stdin is open.
                line = tty.read_line(), if child_stdin.is_some() => {
                    if let Ok(line) = line {
                        let mut data = line.to_vec();
                        data.push(b'\n');
                        let stdin = child_stdin.as_mut().unwrap();
                        if stdin.write_all(&data).await.is_err() {
                            child_stdin = None;
                        }
                    } else {
                        // Session disconnected or no more input.
                        // Drop stdin to signal EOF to the child.
                        child_stdin = None;
                        gone = true;
                    }
                }
            }
        }

        drop(child_stdin);
        let waited = tokio::time::timeout(EXIT_GRACE, child.wait()).await;
        if let Ok(Ok(status)) = waited
            && !status.success()
        {
            let code = status.code().map_or_else(|| "signal".into(), |c| c.to_string());
            let _ = tty.send(&format!("Process exited: {code}\n")).await;
        }

        Some(Leave::Back)
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // kill_on_drop handles cleanup when the child is dropped.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Proven;
    use crate::session::mock_io::MockIo;
    use urf::config::services::Name;
    use urf::config::services::Program;
    use urf::types::station;

    fn test_state() -> State {
        State::new(
            station::Id::parse("KZ2X").unwrap(),
            Proven::Nothing,
            station::Id::parse("N7LEM").unwrap(),
        )
    }

    #[tokio::test]
    async fn spawn_echo_returns_output() {
        let cmd = Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), "echo hello".into()],
            address: Vec::new(),
        });
        let mut mode = SpawnMode::new(cmd);
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert_eq!(output, vec!["hello\n"]);
    }

    #[tokio::test]
    async fn spawn_echoes_the_callsign_env() {
        let cmd = Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), "echo $CALLSIGN".into()],
            address: Vec::new(),
        });
        let mut mode = SpawnMode::new(cmd);
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert_eq!(output, vec!["KZ2X\n"]);
    }

    #[tokio::test]
    async fn a_radio_caller_is_described_to_the_program_it_reached() {
        let sessions = urf::sessions::Sessions::new();
        let record = urf::sessions::SessionRecord {
            remote: Some(urf::transport::Address::Station(station::Id::parse("KZ2X-7").unwrap())),
            port: Some(urf::types::port::Name::parse("vhf1").unwrap()),
            ..urf::sessions::SessionRecord::new(
                station::Id::parse("KZ2X").unwrap(),
                station::Id::parse("N7LEM").unwrap(),
                urf::sessions::Origin::Circuit(urf::transport::Protocol::Netrom),
                std::time::Instant::now(),
            )
        };
        let key = sessions.insert(record);
        let mut state = State::from_key(
            station::Id::parse("KZ2X").unwrap(),
            Proven::Sysop,
            station::Id::parse("N7LEM").unwrap(),
            key,
            &sessions,
        );

        let script = "echo \"$CALLSIGN|$NODE|$PROTOCOL|$REMOTE|$PORT|$ROLES|$AUTHENTICATED\"";
        let mut mode = SpawnMode::new(Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), script.into()],
            address: Vec::new(),
        }));
        let mut io = MockIo::new();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(io.take_output().await, vec!["KZ2X|N7LEM|NETROM|KZ2X-7|vhf1|sysop|true\n"]);
    }

    #[tokio::test]
    async fn a_session_with_no_row_says_only_what_it_knows() {
        let script = "echo \"$CALLSIGN|$NODE|[$PROTOCOL][$REMOTE][$PORT]|[$ROLES]|$AUTHENTICATED\"";
        let mut mode = SpawnMode::new(Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), script.into()],
            address: Vec::new(),
        }));
        let mut io = MockIo::new();
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(io.take_output().await, vec!["KZ2X|N7LEM|[][][]|[]|false\n"]);
    }

    #[tokio::test]
    async fn spawn_bad_command_returns_error() {
        let cmd = Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/nonexistent/program").unwrap(),
            args: vec![],
            address: Vec::new(),
        });
        let mut mode = SpawnMode::new(cmd);
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert!(output[0].contains("Failed to spawn"), "expected spawn error, got: {output:?}");
    }

    #[tokio::test]
    async fn spawn_nonzero_exit_reports_status() {
        let cmd = Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), "exit 42".into()],
            address: Vec::new(),
        });
        let mut mode = SpawnMode::new(cmd);
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert_eq!(output, vec!["Process exited: 42\n"]);
    }

    #[tokio::test]
    async fn spawn_reads_input_line() {
        // Shell script that reads a line and echoes it back.
        let cmd = Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), "read LINE && echo \"GOT: $LINE\"".into()],
            address: Vec::new(),
        });
        let mut mode = SpawnMode::new(cmd);
        let mut io = MockIo::with_input(vec!["test input"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        let output = io.take_output().await;
        assert_eq!(output, vec!["GOT: test input\n"]);
    }

    #[tokio::test]
    async fn the_caller_going_away_ends_a_child_that_would_not() {
        let cmd = Arc::new(SpawnServiceConfig {
            attach: urf::config::services::Attach::Tty,
            name: Name::parse("TEST").unwrap(),
            program: Program::parse("/bin/sh").unwrap(),
            args: vec!["-c".into(), "sleep 300".into()],
            address: Vec::new(),
        });
        let mut mode = SpawnMode::new(cmd);
        let mut io = MockIo::with_input(vec![]);
        let mut state = test_state();

        let ended = tokio::time::timeout(EXIT_GRACE * 3, mode.run(io.tty(), &mut state)).await;
        assert_eq!(ended.expect("the spawn mode should give up on the child"), Some(Leave::Back));
    }
}
