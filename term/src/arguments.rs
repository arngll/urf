// SPDX-License-Identifier: ISC

use std::ffi::OsString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attach {
    Pty { signals: bool },
    Socket,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arguments {
    pub(crate) attach: Attach,
    pub(crate) program: OsString,
    pub(crate) args: Vec<OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "usage: term pty [--no-signals] -- program [argument ...]\n       \
     term socket -- program [argument ...]"
)]
pub(crate) struct Usage;

impl Arguments {
    pub(crate) fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, Usage> {
        let how: Vec<OsString> = args.by_ref().take_while(|arg| arg != "--").collect();
        let how: Vec<Option<&str>> = how.iter().map(|word| word.to_str()).collect();
        let attach = match how[..] {
            [Some("pty")] => Attach::Pty { signals: true },
            [Some("pty"), Some("--no-signals")] => Attach::Pty { signals: false },
            [Some("socket")] => Attach::Socket,
            _ => return Err(Usage),
        };
        let program = args.next().ok_or(Usage)?;
        Ok(Self { attach, program, args: args.collect() })
    }
}

#[cfg(test)]
mod tests;
