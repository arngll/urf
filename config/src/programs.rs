// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use camino::{FromPathBufError, Utf8Path, Utf8PathBuf};

use crate::services::Program;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Daemons(Utf8PathBuf);

impl TryFrom<PathBuf> for Daemons {
    type Error = FromPathBufError;

    fn try_from(directory: PathBuf) -> Result<Self, FromPathBufError> {
        Utf8PathBuf::try_from(directory).map(Self)
    }
}

impl Daemons {
    pub fn path(&self, program: impl AsRef<Path>) -> PathBuf {
        self.0.as_std_path().join(program)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("is not an absolute path")]
pub struct NotAbsolute;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helpers(Utf8PathBuf);

impl Helpers {
    pub fn parse(directory: &str) -> Result<Self, NotAbsolute> {
        let directory = Utf8Path::new(directory);
        if directory.is_absolute() { Ok(Self(directory.to_owned())) } else { Err(NotAbsolute) }
    }

    pub fn path(&self, program: &str) -> PathBuf {
        self.0.join(program).into()
    }

    pub(crate) fn directory(&self) -> &str {
        self.0.as_str()
    }
}

impl crate::Config {
    pub fn helpers(&self, daemons: &Daemons) -> Helpers {
        self.libexec.clone().unwrap_or_else(|| Helpers(daemons.0.clone()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub program: Program,
    pub args: Vec<OsString>,
}

impl fmt::Display for CommandLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.program)?;
        self.args.iter().try_for_each(|arg| write!(f, " {}", arg.display()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Programs {
    pub modem: Vec<CommandLine>,
    pub ipmodemd: Vec<CommandLine>,
    pub packetd: Option<CommandLine>,
    pub aprsd: Option<CommandLine>,
    pub ipgated: Option<CommandLine>,
    pub kissemud: Option<CommandLine>,
}

impl Programs {
    pub fn packetd_and_its_modems(&self) -> Vec<(&'static str, &CommandLine)> {
        let modems = self.modem.iter().map(|modem| ("modem", modem));
        let ipmodemd = self.ipmodemd.iter().map(|ipmodemd| ("ipmodemd", ipmodemd));
        let packetd = self.packetd.iter().map(|packetd| ("packetd", packetd));
        modems.chain(ipmodemd).chain(packetd).collect()
    }

    pub fn clients_of_packetd(&self) -> Vec<(&'static str, &CommandLine)> {
        [("aprsd", &self.aprsd), ("ipgated", &self.ipgated), ("kissemud", &self.kissemud)]
            .into_iter()
            .filter_map(|(name, command)| Some((name, command.as_ref()?)))
            .collect()
    }

    pub fn in_order(&self) -> Vec<(&'static str, &CommandLine)> {
        [self.packetd_and_its_modems(), self.clients_of_packetd()].concat()
    }
}

#[cfg(test)]
mod properties;
