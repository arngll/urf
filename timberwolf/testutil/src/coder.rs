// SPDX-License-Identifier: ISC

//! A reference coder built from C sources, driven one line at a time
//! through its standard input and output.

use std::error::Error;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// A running reference coder.
pub struct Coder {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

/// `bytes` as lowercase hex digits.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes that `text`'s hex digits spell.
pub fn unhex(text: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    (0..text.len())
        .step_by(2)
        .map(|index| {
            Ok(u8::from_str_radix(
                text.get(index..index + 2).ok_or("odd hex")?,
                16,
            )?)
        })
        .collect()
}

impl Coder {
    /// Start `program` with `args`.
    pub fn spawn(program: &str, args: &[String]) -> Result<Self, Box<dyn Error>> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().ok_or("no reference stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("no reference stdout")?);
        Ok(Self {
            child,
            input,
            output,
        })
    }

    /// Send one line and read the line that answers it.
    pub fn ask(&mut self, line: &str) -> Result<String, Box<dyn Error>> {
        writeln!(self.input, "{line}")?;
        let mut answer = String::new();
        if self.output.read_line(&mut answer)? == 0 {
            return Err("reference exited".into());
        }
        Ok(answer.trim_end().to_owned())
    }
}

impl Drop for Coder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
