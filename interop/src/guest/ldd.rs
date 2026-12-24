// SPDX-License-Identifier: ISC

use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Linked {
    pub loader: PathBuf,
    pub libraries: Vec<PathBuf>,
}

pub(super) fn linked(listing: &str) -> Result<Linked, String> {
    let mut loader = None;
    let mut libraries = Vec::new();
    for line in listing.lines().map(str::trim) {
        let (name, found) = line.split_once(" => ").unwrap_or((line, line));
        if found == "not found" {
            return Err(format!("ldd did not find {name}"));
        }
        let path = found.rsplit_once(" (").map_or(found, |(path, _address)| path);
        if name.starts_with('/') {
            loader = Some(PathBuf::from(path));
        } else if path.starts_with('/') {
            libraries.push(PathBuf::from(path));
        }
    }
    let loader = loader.ok_or_else(|| format!("ldd named no loader: {listing:?}"))?;
    Ok(Linked { loader, libraries })
}

#[cfg(test)]
mod tests;
