// SPDX-License-Identifier: ISC

use std::path::Path;

use tokio::process::Command;
use urf::stationd::open_files;
use urf_config::programs::Daemons;

pub fn directory() -> std::io::Result<Daemons> {
    let me = std::env::current_exe()?;
    let directory = me.parent().ok_or(std::io::ErrorKind::NotFound)?;
    Daemons::try_from(directory.to_owned()).map_err(|e| e.into_io_error())
}

pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"URF_") {
            command.env_remove(name);
        }
    }
    open_files::restore_limit(command.as_std_mut());
    command
}

#[cfg(test)]
mod tests {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    use super::*;

    #[test]
    fn the_stations_programs_are_beside_the_one_that_is_running() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(directory().unwrap().path(me.file_name().unwrap()), me);
    }

    #[tokio::test]
    async fn a_program_starts_with_the_limit_on_open_files_that_we_had_before_we_raised_ours() {
        let maximum = getrlimit(Resource::Nofile).maximum;
        setrlimit(Resource::Nofile, Rlimit { current: Some(512), maximum }).unwrap();
        open_files::raise_limit();
        assert_eq!(getrlimit(Resource::Nofile), Rlimit { current: maximum, maximum });

        let mut shell = command(Path::new("/bin/sh"));
        let output = shell.args(["-c", "ulimit -Sn"]).output().await.unwrap();
        assert_eq!(output.stdout, b"512\n");
        assert_eq!(getrlimit(Resource::Nofile), Rlimit { current: maximum, maximum });
    }
}
