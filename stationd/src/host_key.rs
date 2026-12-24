// SPDX-License-Identifier: ISC

use std::path::{Path, PathBuf};

use ssh_key::private::Ed25519Keypair;
use ssh_key::{LineEnding, PrivateKey};

use urf::config::Config;

const NAME: &str = "ssh_host_key";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read the SSH host key {path}: {source}", path = path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("cannot write the SSH host key {path}: {source}", path = path.display())]
    Write { path: PathBuf, source: ssh_key::Error },
}

fn configured(config: &Config) -> Option<&Path> {
    config.services.as_ref()?.ssh.as_ref()?.host_key.as_deref()
}

pub fn at(config: &Config) -> Result<PathBuf, Error> {
    let path = match configured(config) {
        Some(path) => path.to_owned(),
        None if config.storage.in_memory() => config.storage.socket_dir().join(NAME),
        None => config.storage.sqlite_data_dir.join(NAME),
    };
    std::path::absolute(&path).map_err(|source| Error::Read { path, source })
}

fn is_wanted(config: &Config) -> bool {
    let ssh = config.services.as_ref().is_some_and(|services| services.ssh.is_some());
    ssh || config.ttylink.is_some()
}

fn outlives_the_station(config: &Config) -> bool {
    configured(config).is_some() || !config.storage.in_memory()
}

pub fn prepare(config: &Config) -> Result<(), Error> {
    if !is_wanted(config) {
        return Ok(());
    }
    let path = at(config)?;
    if outlives_the_station(config) && is_there(&path)? {
        return Ok(());
    }
    generate(&path)
}

fn is_there(path: &Path) -> Result<bool, Error> {
    match std::fs::File::open(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::Read { path: path.to_owned(), source }),
    }
}

fn generate(path: &Path) -> Result<(), Error> {
    let key = PrivateKey::from(Ed25519Keypair::random(&mut rand::rng()));
    write(&key, path).map_err(|source| Error::Write { path: path.to_owned(), source })?;
    log::info!("SSH: generated a host key at {}", path.display());
    Ok(())
}

fn write(key: &PrivateKey, path: &Path) -> Result<(), ssh_key::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    key.write_openssh_file(path, LineEnding::LF)
}

#[cfg(test)]
mod tests;
