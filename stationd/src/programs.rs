// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::Access;

use stationd::handlers;
use stationd::listening::Error;
use stationd::supervisor::ServiceProgram;
use stationd_session::session::Runs;
use urf::stationd::lookup::Service;
use urf_config::Config;
use urf_config::destinations::{self, Destinations};
use urf_config::programs::{CommandLine, Daemons, Helpers};

use crate::router::{answers_over_the_air, over_the_air};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Listed {
    name: String,
    path: PathBuf,
}

impl Listed {
    fn new(name: impl fmt::Display, path: PathBuf) -> Self {
        Self { name: name.to_string(), path }
    }
}

impl fmt::Display for Listed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.path.display())
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the station would start programs that cannot be run:\n  {}", .0.join("\n  "))]
pub(crate) struct CannotRun(Vec<String>);

pub(crate) fn services(
    sc: &Config,
    daemons: &Daemons,
    helpers: &Helpers,
    config_path: &Path,
) -> Vec<ServiceProgram> {
    let service = |service: Service, stanza| ServiceProgram {
        service,
        path: daemons.path(service.to_string()),
        stanza,
        config: None,
        takes_descriptors: false,
    };
    let mut programs = vec![
        service(Service::Userd, sc.userd_stanza()),
        service(Service::Messagesd, sc.messagesd_stanza(helpers)),
    ];
    programs.extend(sc.chatd_stanza().map(|stanza| ServiceProgram {
        takes_descriptors: true,
        ..service(Service::Chatd, stanza)
    }));
    if sc.services.as_ref().is_some_and(|services| services.http.is_some()) {
        programs.push(ServiceProgram {
            config: Some(config_path.to_owned()),
            takes_descriptors: true,
            ..service(Service::Webd, "webd {\n}\n".to_owned())
        });
    }
    programs
}

pub(crate) fn listed(
    sc: &Config,
    destinations: &Destinations,
    daemons: &Daemons,
    helpers: &Helpers,
    config_path: &Path,
) -> Result<Vec<Listed>, Error> {
    let named = |(name, command): (&str, &CommandLine)| {
        Listed::new(name, daemons.path(command.program.as_path()))
    };
    let mut programs: Vec<Listed> =
        sc.programs.packetd_and_its_modems().into_iter().map(named).collect();
    let services = services(sc, daemons, helpers, config_path);
    programs.extend(services.into_iter().map(|program| Listed::new(program.service, program.path)));
    programs.extend(sc.programs.clients_of_packetd().into_iter().map(named));
    if sc.lsockemud.is_some() {
        programs.push(Listed::new("lsockemud", daemons.path("lsockemud")));
    }

    let certificate = internet_utils::tls::files(sc.tls.as_ref(), &sc.storage.sockets);
    let listeners = handlers::listeners(sc, destinations, helpers, certificate.as_ref())?;
    programs.extend(
        listeners.into_iter().map(|listener| Listed::new(listener.protocol, listener.program)),
    );
    let helper = |name: &str| Listed::new(name, helpers.path(name));
    if sc.services.as_ref().is_some_and(|services| services.ssh.is_some()) {
        programs.push(helper("sftp"));
    }
    let sessions = sessions(sc, destinations, helpers);
    programs.extend(
        ["ubbnode", "term"]
            .map(helper)
            .into_iter()
            .filter(|program| sessions.contains(&program.path)),
    );
    if sc.mail().is_some_and(|mail| !mail.forward_remotes.is_empty()) {
        programs.push(helper("rfmsgsfwd"));
    }
    programs.extend(sc.services.iter().flat_map(|services| &services.spawn).map(|spawn| {
        Listed::new(format_args!("spawn {}", spawn.name), spawn.program.as_path().to_owned())
    }));

    let mut seen = HashSet::new();
    programs.retain(|program| seen.insert(program.clone()));
    Ok(programs)
}

fn sessions(sc: &Config, destinations: &Destinations, helpers: &Helpers) -> HashSet<PathBuf> {
    let ubbnode = helpers.path("ubbnode");
    let term = helpers.path("term");
    let runs = |service| match Runs::of(&service, &ubbnode) {
        Runs::Program { program, .. } => Some(program),
        Runs::TtyLink(()) => None,
    };
    let mut programs = HashSet::new();
    if sc.tnc.is_some() {
        let called = answers_over_the_air(sc, destinations).into_iter().filter_map(runs);
        programs.extend(called.map(|program| over_the_air(program, &term).path));
    }
    let logs_callers_in = sc.services.as_ref().is_some_and(|services| {
        services.telnet.is_some() || services.ssh.is_some() || services.http.is_some()
    });
    if logs_callers_in {
        programs.extend(runs(destinations::Service::Node).map(|program| program.path));
    }
    let connected = destinations.listening().map(|listening| listening.service.clone());
    programs.extend(connected.filter_map(runs).map(|program| program.path));
    programs
}

pub(crate) fn runnable(
    programs: &[Listed],
    executable: impl Fn(&Path) -> io::Result<()>,
) -> Result<(), CannotRun> {
    let cannot: Vec<String> = programs
        .iter()
        .filter_map(|program| Some(format!("{program}: {}", executable(&program.path).err()?)))
        .collect();
    if cannot.is_empty() { Ok(()) } else { Err(CannotRun(cannot)) }
}

pub(crate) fn path() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

fn is_only_a_name(program: &Path) -> bool {
    program.parent().is_some_and(|directory| directory.as_os_str().is_empty())
}

pub(crate) fn path_searched(programs: &[Listed], path: &OsStr) -> Option<String> {
    programs
        .iter()
        .any(|program| is_only_a_name(&program.path))
        .then(|| format!("PATH searched: {}", path.display()))
}

pub(crate) fn executable(program: &Path, path: &OsStr) -> io::Result<()> {
    if !is_only_a_name(program) {
        return executable_file(program);
    }
    std::env::split_paths(path)
        .find_map(|directory| executable_file(&directory.join(program)).ok())
        .ok_or_else(|| {
            let why = format!("not found in PATH, which is {}", path.display());
            io::Error::new(io::ErrorKind::NotFound, why)
        })
}

fn executable_file(path: &Path) -> io::Result<()> {
    if std::fs::metadata(path)?.is_dir() {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    Ok(rustix::fs::access(path, Access::EXEC_OK)?)
}

#[cfg(test)]
mod tests;
