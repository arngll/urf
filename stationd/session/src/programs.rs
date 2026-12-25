// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};

use tokio::process::Command;

pub fn directory() -> std::io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    me.parent().map(ToOwned::to_owned).ok_or_else(|| std::io::ErrorKind::NotFound.into())
}

pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"URF_") {
            command.env_remove(name);
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stations_programs_are_beside_the_one_that_is_running() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(directory().unwrap().join(me.file_name().unwrap()), me);
    }
}
