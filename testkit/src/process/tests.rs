// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_child_keeps_its_streams_apart_and_its_log_whole() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("sh.log");
    let child = spawn_with(
        Path::new("sh"),
        &["-c", "echo told; echo said >&2; echo 'x is ready now'"],
        &log,
        &[],
    );
    assert_eq!(child.name(), "sh");
    assert_eq!(child.says("x is", Duration::from_secs(5)), " ready now");
    assert_eq!(child.told(), "told\nx is ready now\n");
    // A separate thread reads stderr, and it may not have read "said" by
    // the time stdout's last line is seen.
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
    let child = spawn_with(Path::new("sh"), &["-c", "echo told; echo said >&2; exit 3"], &log, &[]);
    let output = child.wait_exit(Duration::from_secs(5));
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "told\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "said\n");
    assert_eq!(std::fs::read_to_string(&log).unwrap().len(), "told\nsaid\n".len());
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

#[test]
fn a_child_names_its_process_and_its_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("sh.log");
    let child = spawn_with(Path::new("sh"), &["-c", "echo $$"], &log, &[]);
    let id = child.id();
    assert_eq!(child.log(), log);
    assert_eq!(child.wait_exit(Duration::from_secs(5)).stdout, format!("{id}\n").into_bytes());
}

#[test]
fn a_childs_tail_is_its_last_forty_lines() {
    let dir = tempfile::tempdir().unwrap();
    let child = spawn_with(
        Path::new("sh"),
        &["-c", "for n in $(seq 1 50); do echo line $n; done"],
        &dir.path().join("sh.log"),
        &[],
    );
    child.says("line 50", Duration::from_secs(5));
    assert_eq!(child.tail(), (11..=50).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n"));
}

#[test]
#[should_panic(expected = "true never said \"ready\" within 50ms; it said:\n")]
fn a_child_that_never_says_it_fails_the_test() {
    let dir = tempfile::tempdir().unwrap();
    let child = spawn_with(Path::new("true"), &[], &dir.path().join("true.log"), &[]);
    child.says("ready", Duration::from_millis(50));
}

const PUBLISHES_X: &str =
    r#"echo started; echo '[{"service":"x","address":"127.0.0.1:4242"}]' > "$2"; sleep 5"#;

#[test]
fn a_child_is_asked_where_a_service_it_published_is() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("sh.log");
    std::fs::write(dir.path().join("sh.ports"), "an earlier run's").unwrap();
    let mut child = spawn_publishing(Path::new("sh"), &["-c", PUBLISHES_X, "sh"], &log, &[]);
    assert_eq!(child.bound("x", Duration::from_secs(5)), "127.0.0.1:4242".parse().unwrap());
}

#[test]
#[should_panic(
    expected = "sh bound no y; it bound [{\"service\":\"x\",\"address\":\"127.0.0.1:4242\"}]"
)]
fn asking_for_a_service_a_child_did_not_bind_fails_the_test() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("sh.log");
    let mut child = spawn_publishing(Path::new("sh"), &["-c", PUBLISHES_X, "sh"], &log, &[]);
    child.bound("y", Duration::from_secs(5));
}

#[test]
#[should_panic(expected = "sh did not publish what it bound for x: ")]
fn a_child_that_exits_before_it_publishes_fails_the_test_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("sh.log");
    let mut child = spawn_publishing(Path::new("sh"), &["-c", "exit 3", "sh"], &log, &[]);
    child.bound("x", Duration::from_secs(60));
}

#[test]
fn a_child_that_has_exited_says_how() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = spawn_with(Path::new("sh"), &["-c", "exit 4"], &dir.path().join("sh.log"), &[]);
    let status = crate::wait::polled(Duration::from_secs(5), || child.try_wait());
    assert_eq!(status.and_then(|s| s.code()), Some(4));
}

#[test]
fn a_child_asked_to_stop_is_ended_by_sigterm() {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir().unwrap();
    let child = spawn_with(Path::new("sleep"), &["30"], &dir.path().join("sleep.log"), &[]);
    child.sigterm();
    let output = child.wait_exit(Duration::from_secs(5));
    assert_eq!(output.status.signal(), Some(15));
}

#[test]
#[should_panic(expected = "sleep did not exit within 50ms; stdout:  stderr: ")]
fn a_child_that_does_not_exit_in_time_is_killed_and_fails_the_test() {
    let dir = tempfile::tempdir().unwrap();
    let child = spawn_with(Path::new("sleep"), &["30"], &dir.path().join("sleep.log"), &[]);
    child.wait_exit(Duration::from_millis(50));
}

#[test]
fn a_child_comes_up_when_it_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let script = &["-c", "echo starting; echo ready"];
    let mut child = spawn_with(Path::new("sh"), script, &dir.path().join("sh.log"), &[]);
    child.comes_up("ready");
    assert_eq!(child.told(), "starting\nready\n");
}

#[test]
#[should_panic(expected = "false ended (exit status: 1) before it said \"ready\":\n")]
fn a_child_that_ends_before_it_comes_up_fails_the_test() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = spawn_with(Path::new("false"), &[], &dir.path().join("false.log"), &[]);
    child.comes_up("ready");
}
