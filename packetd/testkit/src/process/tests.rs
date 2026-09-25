// SPDX-License-Identifier: MIT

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
