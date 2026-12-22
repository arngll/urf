// SPDX-License-Identifier: ISC

//! A reference coder built from C sources.  It reads one command per line
//! on its standard input and writes one line in reply on its standard
//! output.

use std::error::Error;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// A running reference coder.
pub struct Coder {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Coder {
    /// Starts `program` with `args`.
    pub fn spawn(program: &str, args: &[String]) -> Result<Self, Box<dyn Error>> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().ok_or("no reference stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("no reference stdout")?);
        Ok(Self { child, input, output })
    }

    /// Sends one line and returns the line that the coder writes in reply.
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
