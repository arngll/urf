// SPDX-License-Identifier: ISC

use std::path::Path;
use std::time::Duration;

use super::Program;
use stationd_session::tty::Terminal;
use urf_config::destinations::Service;
use urf_config::services::Attach;
use urf_term::{Charset, Config, EchoPolicy, LineEnding, Mode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runs<T> {
    Program { program: Program, mode: Mode },
    TtyLink(T),
}

impl<T: Clone> Runs<T> {
    pub fn of(service: &Service<T>, ubbnode: &Path) -> Self {
        let cooked = |args: &[&str]| Self::Program {
            program: running_ubbnode(ubbnode, args),
            mode: Mode::Cooked,
        };
        match service {
            Service::Node => Self::Program { program: node(ubbnode), mode: Mode::Cooked },
            Service::Bbs => cooked(&["bbs"]),
            Service::Chat => cooked(&["chat"]),
            Service::Convers => cooked(&["convers"]),
            Service::Gateway(gateway) => cooked(&["gateway", gateway.name.as_str()]),
            Service::Abtp => {
                Self::Program { program: running_ubbnode(ubbnode, &["abtp"]), mode: Mode::Raw }
            }
            Service::Spawn(spawn) => Self::Program {
                program: Program {
                    path: spawn.program.as_path().to_path_buf(),
                    args: spawn.args.clone(),
                    attach: spawn.attach,
                    service: spawn.name.to_string(),
                },
                mode: Mode::Cooked,
            },
            Service::TtyLink(port) => Self::TtyLink(port.clone()),
        }
    }

    pub fn has_window(&self) -> bool {
        matches!(self, Self::Program { program: Program { attach: Attach::Pty { .. }, .. }, .. })
    }
}

pub fn node(ubbnode: &Path) -> Program {
    running_ubbnode(ubbnode, &["node"])
}

fn running_ubbnode(ubbnode: &Path, args: &[&str]) -> Program {
    Program {
        path: ubbnode.to_path_buf(),
        args: args.iter().map(Into::into).collect(),
        attach: Attach::Tty,
        service: args[0].to_owned(),
    }
}

pub fn internet_terminal(local_echo: bool) -> Terminal {
    let config = Config {
        echo: (!local_echo).then_some(EchoPolicy::Character),
        line_ending: LineEnding::CrLf,
        mode: Mode::Cooked,
        charset: Charset::Ascii,
    };
    Terminal { config, hold: Duration::ZERO, size: None }
}

#[cfg(test)]
mod tests;
