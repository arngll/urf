// SPDX-License-Identifier: MIT

//! il2p-test's coder, driven through tools/il2p-reference.c.

use std::error::Error;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub(crate) struct Reference {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>, Box<dyn Error>> {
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

impl Reference {
    pub(crate) fn spawn(program: &str, sync_tolerance: u32) -> Result<Self, Box<dyn Error>> {
        let mut child = Command::new(program)
            .arg(sync_tolerance.to_string())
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

    fn ask(&mut self, command: char, bytes: &[u8]) -> Result<String, Box<dyn Error>> {
        writeln!(self.input, "{command} {}", hex(bytes))?;
        let mut answer = String::new();
        if self.output.read_line(&mut answer)? == 0 {
            return Err("reference exited".into());
        }
        Ok(answer.trim_end().to_owned())
    }

    /// The packet as il2p-test encodes it, trailing CRC included.
    pub(crate) fn encode(&mut self, packet: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
        unhex(&self.ask('E', packet)?)
    }

    /// The packet as il2p-test encodes it with a Type 0 header.
    pub(crate) fn encode_type_0(&mut self, packet: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
        unhex(&self.ask('T', packet)?)
    }

    /// The packet il2p-test decodes from `wire`, or its result code.
    pub(crate) fn decode(
        &mut self,
        wire: &[u8],
    ) -> Result<Result<Vec<u8>, String>, Box<dyn Error>> {
        let answer = self.ask('D', wire)?;
        Ok(match answer.strip_prefix("ok ") {
            Some(packet) => Ok(unhex(packet)?),
            None => Err(answer),
        })
    }
}

impl Drop for Reference {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
