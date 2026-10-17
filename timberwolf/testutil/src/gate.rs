// SPDX-License-Identifier: ISC

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Verdict {
    pub status: Option<i32>,
    pub report: Value,
    pub stderr: String,
}

pub fn compare(script: &str, input: &Value) -> Verdict {
    let mut child = Command::new("sh")
        .args([script, "--compare"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh");
    let _ = child.stdin.take().expect("the script's stdin").write_all(input.to_string().as_bytes());
    let output = child.wait_with_output().expect("the script's output");
    Verdict {
        status: output.status.code(),
        report: serde_json::from_slice(&output.stdout).unwrap_or(Value::Null),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_is_not_there_has_no_status_and_an_empty_report() {
        let verdict = compare("/nonexistent/tool.sh", &serde_json::json!({}));
        assert_eq!(verdict.status, Some(127));
        assert_eq!(verdict.report, serde_json::Value::Null);
    }
}
