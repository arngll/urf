// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::path::Path;

pub fn load(path: &Path) -> std::io::Result<HashSet<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashSet::new()),
        Err(e) => Err(e),
    }
}

pub fn record(path: &Path, name: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{name}")?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_not_yet_written_names_no_object() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join("killed")).unwrap(), HashSet::new());
    }

    #[test]
    fn each_object_recorded_is_named_when_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("killed");
        record(&path, "LEMFEST").unwrap();
        record(&path, "SWAP MEET").unwrap();
        assert_eq!(
            load(&path).unwrap(),
            HashSet::from(["LEMFEST".to_owned(), "SWAP MEET".to_owned()])
        );
    }
}
