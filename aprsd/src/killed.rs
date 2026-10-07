// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::path::Path;

pub fn load(_path: &Path) -> std::io::Result<HashSet<String>> {
    todo!()
}

pub fn record(_path: &Path, _name: &str) -> std::io::Result<()> {
    todo!()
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
